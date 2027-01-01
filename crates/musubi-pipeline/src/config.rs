//! Configuración de la orquestación (§5, §5.1).
//!
//! [`PipelineConfig`] reúne las versiones aplicables por etapa (etiqueta de
//! etapa, modelo, prompt y esquema), los ajustes por etapa, el destino remoto y
//! los límites de concurrencia. La configuración tipográfica solo entra en la
//! huella de `budget`, `sfx_anchor`, `typeset` y `export`; el destino remoto,
//! en la de `bible` y `translate`; los límites, en ninguna.
//!
//! `detect` tiene dos versiones: la de las cajas de la página, que está en
//! [`PipelineConfig::detection`], y la de la máscara de texto
//! ([`PipelineConfig::text_mask_version`]). Las dos salen de `musubi-vision`, como
//! las de `bubble_seg`, `panels_order` y `classify`. `panels_order` tiene además la de
//! las reglas del dominio que asocian y numeran ([`PipelineConfig::reading_order_version`]).
//!
//! `clean` tiene, además de la versión con la que se calcula el área, los ajustes y la
//! identidad del relleno ([`PipelineConfig::inpaint`], [`PipelineConfig::inpainter`]).
//!
//! `ocr` tiene un lector por idioma de origen ([`PipelineConfig::ocr_reader`]). Solo
//! entra en la huella el del capítulo. La versión de la etapa cubre lo que comparten.
//!
//! Ningún `Debug` muestra claves ni valores de los ajustes, la familia
//! tipográfica ni el destino.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroUsize;

use musubi_domain::order::READING_ORDER_VERSION;
use musubi_domain::stages::translation::ProviderTarget;
use musubi_domain::{Fingerprint, SourceLanguage, StageKind};
use musubi_vision::detector::{DetectionSettings, TEXT_MASK_VERSION};
use musubi_vision::{
    BUBBLE_SEG_VERSION, CLASSIFY_VERSION, CLEAN_VERSION, InpaintSettings, PANELS_VERSION,
    lama_manga, manga_ocr, paddle_ocr,
};

/// Error de construcción de la configuración.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("el límite de concurrencia {field} debe ser mayor que cero")]
    ZeroLimit { field: &'static str },
}

/// Versiones aplicables a una etapa. Los valores son etiquetas técnicas; su
/// `Debug` solo muestra longitudes para no exponer ajustes sensibles en logs.
#[derive(Clone, PartialEq, Eq)]
pub struct StageVersion {
    pub stage: StageKind,
    /// Versión de la etapa, modelo o adaptador.
    pub version: String,
    /// Etiqueta del modelo o motor.
    pub model: String,
    /// Versión del prompt.
    pub prompt: String,
    /// Versión del esquema de salida.
    pub schema: String,
}

impl fmt::Debug for StageVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StageVersion")
            .field("stage", &self.stage)
            .field("version_len", &self.version.len())
            .field("model_len", &self.model.len())
            .field("prompt_len", &self.prompt.len())
            .field("schema_len", &self.schema.len())
            .finish()
    }
}

impl StageVersion {
    /// Versión por defecto: etiqueta `1`, sin modelo, prompt ni esquema.
    pub fn for_stage(stage: StageKind) -> Self {
        Self {
            stage,
            version: "1".to_owned(),
            model: String::new(),
            prompt: String::new(),
            schema: String::new(),
        }
    }

    pub fn new(
        stage: StageKind,
        version: impl Into<String>,
        model: impl Into<String>,
        prompt: impl Into<String>,
        schema: impl Into<String>,
    ) -> Self {
        Self {
            stage,
            version: version.into(),
            model: model.into(),
            prompt: prompt.into(),
            schema: schema.into(),
        }
    }
}

/// Ajustes técnicos de una etapa, en pares clave/valor ordenados.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct StageSettings {
    entries: BTreeMap<String, String>,
}

impl fmt::Debug for StageSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StageSettings")
            .field("len", &self.entries.len())
            .finish()
    }
}

impl StageSettings {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.entries.insert(key.into(), value.into());
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter<'a>(&'a self) -> impl Iterator<Item = (&'a str, &'a str)> + 'a {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }
}

/// Fuente tipográfica de la configuración de composición.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FontSpec {
    pub family: String,
    pub fingerprint: Fingerprint,
    pub face_index: u32,
}

impl fmt::Debug for FontSpec {
    /// No muestra la familia, que elige el usuario.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FontSpec")
            .field("fingerprint", &self.fingerprint)
            .field("face_index", &self.face_index)
            .finish_non_exhaustive()
    }
}

/// Configuración tipográfica de la orquestación. Solo entra en la huella de
/// las etapas que componen o miden texto (`budget`, `sfx_anchor`, `typeset`)
/// y de `export`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct TypographyConfig {
    pub font: Option<FontSpec>,
    /// Tamaño mínimo y máximo en puntos, en milésimas para que la huella sea
    /// exacta sin depender de `f32`.
    pub min_size_milli_pt: Option<u32>,
    pub max_size_milli_pt: Option<u32>,
    /// Margen interior en milésimas del lado menor.
    pub inner_margin_milli: Option<u16>,
}

/// Límites de concurrencia. Ambos deben ser mayores que cero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConcurrencyLimits {
    pages_in_flight: NonZeroUsize,
    cpu_tasks: NonZeroUsize,
}

impl ConcurrencyLimits {
    pub fn new(pages_in_flight: usize, cpu_tasks: usize) -> Result<Self, ConfigError> {
        let pages_in_flight = NonZeroUsize::new(pages_in_flight).ok_or(ConfigError::ZeroLimit {
            field: "pages_in_flight",
        })?;
        let cpu_tasks =
            NonZeroUsize::new(cpu_tasks).ok_or(ConfigError::ZeroLimit { field: "cpu_tasks" })?;
        Ok(Self {
            pages_in_flight,
            cpu_tasks,
        })
    }

    pub const fn pages_in_flight(self) -> NonZeroUsize {
        self.pages_in_flight
    }

    pub const fn cpu_tasks(self) -> NonZeroUsize {
        self.cpu_tasks
    }
}

impl Default for ConcurrencyLimits {
    fn default() -> Self {
        Self {
            pages_in_flight: NonZeroUsize::new(2).unwrap_or(NonZeroUsize::MIN),
            cpu_tasks: NonZeroUsize::new(2).unwrap_or(NonZeroUsize::MIN),
        }
    }
}

/// Configuración completa de la orquestación compartida.
#[derive(Clone)]
pub struct PipelineConfig {
    versions: BTreeMap<StageKind, StageVersion>,
    detection: DetectionSettings,
    text_mask_version: String,
    reading_order_version: String,
    ocr_readers: BTreeMap<SourceLanguage, String>,
    inpaint: InpaintSettings,
    inpainter: String,
    stage_settings: BTreeMap<StageKind, StageSettings>,
    typography: TypographyConfig,
    limits: ConcurrencyLimits,
    remote_target: Option<ProviderTarget>,
    remote_images: bool,
}

impl PipelineConfig {
    pub fn new(limits: ConcurrencyLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    pub fn with_limits(mut self, limits: ConcurrencyLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn set_limits(&mut self, limits: ConcurrencyLimits) {
        self.limits = limits;
    }

    pub const fn limits(&self) -> ConcurrencyLimits {
        self.limits
    }

    pub fn set_version(&mut self, version: StageVersion) -> &mut Self {
        self.versions.insert(version.stage, version);
        self
    }

    pub fn version(&self, stage: StageKind) -> Option<&StageVersion> {
        self.versions.get(&stage)
    }

    /// Ajustes con los que se buscan las cajas de una página. Son a la vez los
    /// del detector que registra [`crate::Orchestrator::register_models`] y,
    /// con la versión del algoritmo y la huella del modelo, los que entran en la
    /// huella de esa unidad de `detect`.
    pub const fn detection(&self) -> &DetectionSettings {
        &self.detection
    }

    pub fn set_detection(&mut self, settings: DetectionSettings) -> &mut Self {
        self.detection = settings;
        self
    }

    /// Versión del algoritmo de la máscara de texto de una región. Es lo único
    /// de la configuración que entra en la huella de esa unidad de `detect`: la
    /// máscara no usa el modelo ni los ajustes con los que se buscan las cajas.
    /// Así, cambiarla no repite la detección de la página, ni al revés.
    pub fn text_mask_version(&self) -> &str {
        &self.text_mask_version
    }

    pub fn set_text_mask_version(&mut self, version: impl Into<String>) -> &mut Self {
        self.text_mask_version = version.into();
        self
    }

    /// Versión de las reglas que asocian los textos a las viñetas y los numeran. Entra
    /// en la huella de `panels_order` junto a la versión de la etapa, que es la del
    /// segmentador de viñetas.
    pub fn reading_order_version(&self) -> &str {
        &self.reading_order_version
    }

    pub fn set_reading_order_version(&mut self, version: impl Into<String>) -> &mut Self {
        self.reading_order_version = version.into();
        self
    }

    /// Identidad del lector de un idioma: versión del algoritmo y huellas de sus
    /// modelos y su vocabulario. `None` si no hay lector. En la huella de `ocr` solo
    /// entra la del idioma del capítulo: añadir o cambiar el lector de otro no deja
    /// nada obsoleto.
    pub fn ocr_reader(&self, language: SourceLanguage) -> Option<&str> {
        self.ocr_readers.get(&language).map(String::as_str)
    }

    pub fn set_ocr_reader(
        &mut self,
        language: SourceLanguage,
        identity: impl Into<String>,
    ) -> &mut Self {
        self.ocr_readers.insert(language, identity.into());
        self
    }

    /// Ajustes con los que se rellena lo que se limpia: cuánto fondo uniforme basta para
    /// no usar el modelo (§6.4). Son a la vez los del relleno que registra
    /// [`crate::Orchestrator::register_models`] y los que entran en la huella de `clean`.
    pub const fn inpaint(&self) -> &InpaintSettings {
        &self.inpaint
    }

    pub fn set_inpaint(&mut self, settings: InpaintSettings) -> &mut Self {
        self.inpaint = settings;
        self
    }

    /// Identidad del relleno: la versión de sus algoritmos y la huella de su modelo. Entra
    /// en la huella de `clean`.
    pub fn inpainter(&self) -> &str {
        &self.inpainter
    }

    pub fn set_inpainter(&mut self, identity: impl Into<String>) -> &mut Self {
        self.inpainter = identity.into();
        self
    }

    pub fn set_stage_setting(
        &mut self,
        stage: StageKind,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> &mut Self {
        self.stage_settings
            .entry(stage)
            .or_default()
            .set(key, value);
        self
    }

    pub fn stage_settings(&self, stage: StageKind) -> Option<&StageSettings> {
        self.stage_settings.get(&stage)
    }

    pub fn typography(&self) -> &TypographyConfig {
        &self.typography
    }

    pub fn set_typography(&mut self, typography: TypographyConfig) -> &mut Self {
        self.typography = typography;
        self
    }

    /// Destino remoto efectivo para `bible` y `translate`. Sin destino
    /// configurado, o con un proveedor local (D4, posterior al MVP), las
    /// unidades remotas quedan pendientes de consentimiento.
    pub fn remote_target(&self) -> Option<&ProviderTarget> {
        self.remote_target.as_ref()
    }

    pub fn set_remote_target(&mut self, target: Option<ProviderTarget>) -> &mut Self {
        self.remote_target = target;
        self
    }

    /// Si las peticiones remotas adjuntan imágenes de origen (D2: no por
    /// defecto; requiere consentimiento de imágenes).
    pub const fn remote_images(&self) -> bool {
        self.remote_images
    }

    pub fn set_remote_images(&mut self, enabled: bool) -> &mut Self {
        self.remote_images = enabled;
        self
    }
}

/// Versiones de las etapas incluidas en el programa. Es su única fuente: la CLI
/// y Desktop parten de ella aunque no registren algún ejecutor. Con otra, cada
/// una vería obsoleto lo que hizo la otra.
impl Default for PipelineConfig {
    fn default() -> Self {
        let mut versions = BTreeMap::new();
        for stage in [
            StageKind::Ingest,
            StageKind::Detect,
            StageKind::BubbleSeg,
            StageKind::PanelsOrder,
            StageKind::Classify,
            StageKind::Ocr,
            StageKind::Bible,
            StageKind::EffectiveClassification,
            StageKind::Clean,
            StageKind::Budget,
            StageKind::Translate,
            StageKind::ResolveNotes,
            StageKind::SfxAnchor,
            StageKind::Typeset,
            StageKind::Export,
        ] {
            versions.insert(stage, StageVersion::for_stage(stage));
        }
        for (stage, version) in [
            (StageKind::BubbleSeg, BUBBLE_SEG_VERSION),
            (StageKind::PanelsOrder, PANELS_VERSION),
            (StageKind::Classify, CLASSIFY_VERSION),
            (StageKind::Clean, CLEAN_VERSION),
        ] {
            versions.insert(stage, StageVersion::new(stage, version, "", "", ""));
        }
        Self {
            versions,
            detection: DetectionSettings::default(),
            text_mask_version: TEXT_MASK_VERSION.to_owned(),
            reading_order_version: READING_ORDER_VERSION.to_owned(),
            ocr_readers: BTreeMap::from([
                (SourceLanguage::Japanese, manga_ocr::identity()),
                (SourceLanguage::English, paddle_ocr::identity()),
            ]),
            inpaint: InpaintSettings::default(),
            inpainter: lama_manga::identity(),
            stage_settings: BTreeMap::new(),
            typography: TypographyConfig::default(),
            limits: ConcurrencyLimits::default(),
            remote_target: None,
            remote_images: false,
        }
    }
}

impl fmt::Debug for PipelineConfig {
    /// Solo muestra límites, contadores y si hay destino remoto; no expone
    /// ajustes, versiones ni el destino configurado.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipelineConfig")
            .field("limits", &self.limits)
            .field("versions", &self.versions.len())
            .field("stage_settings", &self.stage_settings.len())
            .field("typography", &self.typography)
            .field("remote_target_configured", &self.remote_target.is_some())
            .field("remote_images", &self.remote_images)
            .finish()
    }
}
