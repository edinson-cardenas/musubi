//! Contrato de los ejecutores de etapa y su registro (§3.1, §5, §6.7).
//!
//! Están conectadas `detect` ([`crate::DetectStage`]), `bubble_seg`
//! ([`crate::BubbleSegStage`]), `panels_order` ([`crate::PanelsOrderStage`]),
//! `classify` ([`crate::ClassifyStage`]), `ocr` ([`crate::OcrStage`]), la clasificación
//! efectiva ([`crate::EffectiveClassificationStage`]) y `clean` ([`crate::CleanStage`]). Las
//! demás se conectan entre S4 y S6. El pipeline les pasa datos del dominio, coordina la
//! ejecución fuera de transacción y confirma su resultado en una transacción corta. Los
//! ejecutores no acceden al [`musubi_store::Project`]: solo calculan y devuelven propuestas
//! y recursos; el pipeline publica los recursos y aplica los cambios con
//! [`musubi_store::ChapterWriter`].
//!
//! Una salida de etapa es siempre una propuesta automática: la aplicación
//! debe usar los editores de campos del dominio (`*_mut().propose(..)`),
//! que rechazan sobrescribir decisiones humanas o descartes. El pipeline
//! retira las aprobaciones que el cambio deja sin valor (§4.4); un ejecutor
//! nunca las toca.
//!
//! **Traducción.** `translate` propone el texto, el personaje y el registro de
//! una región con [`crate::TranslationContext::propose`]. Así la traducción
//! lleva la huella de lo que se tradujo y del contexto del capítulo, y se
//! marca `StaleTranslation` si después cambia. La huella se calcula con el
//! personaje y el registro que deja esa misma respuesta. Una propuesta con
//! cualquier otra huella nace obsoleta, y una sin huella nunca se marca. El
//! término y la explicación de una nota siguen la misma regla con
//! [`crate::TranslationContext::propose_note`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::Ingestor;
use musubi_domain::stages::translation::RemoteAuthorization;
use musubi_domain::stages::vision::Inpainter;
use musubi_domain::{
    AssetRef, AssetRole, ChapterContent, Fingerprint, OwnedImage, PageId, RegionId, SourceLanguage,
    StageKind, UnitResult,
};
use musubi_ingest::LocalIngestor;
use musubi_store::{ChapterWriter, PageConflicts, PublishedAsset, SeriesSnapshot, StoreError};

use crate::cancel::CancellationToken;
use crate::clean::Cleaning;
use crate::config::PipelineConfig;
use crate::editorial::SceneReader;
use crate::editorial::inputs::{Settings, TranslationContext};
use crate::images::{PageImages, WorkImageFailure};
use crate::models::ModelFailure;
use crate::unit::UnitKey;

const STAGE_NAMES: [(StageKind, &str); 15] = [
    (StageKind::Ingest, "ingest"),
    (StageKind::Detect, "detect"),
    (StageKind::BubbleSeg, "bubble_seg"),
    (StageKind::PanelsOrder, "panels_order"),
    (StageKind::Classify, "classify"),
    (StageKind::Ocr, "ocr"),
    (StageKind::Bible, "bible"),
    (
        StageKind::EffectiveClassification,
        "effective_classification",
    ),
    (StageKind::Clean, "clean"),
    (StageKind::Budget, "budget"),
    (StageKind::Translate, "translate"),
    (StageKind::ResolveNotes, "resolve_notes"),
    (StageKind::SfxAnchor, "sfx_anchor"),
    (StageKind::Typeset, "typeset"),
    (StageKind::Export, "export"),
];

/// Nombre de una etapa en las opciones, los mensajes y los informes (§5).
pub fn stage_name(stage: StageKind) -> &'static str {
    // La tabla sigue el orden de `StageKind`; lo comprueba una prueba.
    STAGE_NAMES[stage as usize].1
}

/// Nombres de todas las etapas, en su orden.
pub fn stage_names() -> impl Iterator<Item = &'static str> {
    STAGE_NAMES.iter().map(|(_, name)| *name)
}

pub fn stage_from_name(name: &str) -> Option<StageKind> {
    STAGE_NAMES
        .iter()
        .find(|(_, known)| *known == name)
        .map(|(stage, _)| *stage)
}

/// Error de ejecución de una etapa. `Debug` y `Display` no incluyen rutas,
/// texto editorial ni secretos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StageError {
    /// Corte controlado solicitado por el ejecutor o por la orquestación.
    /// La unidad no se marca como fallida.
    #[error("interrupción controlada de la ejecución")]
    Interrupted,
    /// Falta el modelo de la etapa, no se pudo cargar o no hay ninguno para el idioma
    /// del capítulo. No es un fallo de la unidad: no se guarda como `Failed` y queda
    /// como estaba. El pipeline no despacha en esta ejecución más unidades de la etapa
    /// con la misma forma de alcance ([`crate::UnitOutcome::ModelUnavailable`]), salvo en
    /// `clean`, donde solo lo necesitan algunas páginas.
    #[error("el modelo de la etapa no está disponible")]
    ModelUnavailable,
    /// No se puede usar la imagen de la página.
    #[error("la imagen de la página no se puede usar: {0}")]
    PageImage(#[from] WorkImageFailure),
    /// La imagen de la página supera el tamaño que admite la etapa. Repetir la
    /// unidad no lo resuelve ([`crate::UnitReport::too_large`]).
    #[error("la imagen de la página supera el tamaño que admite la etapa")]
    ImageTooLarge,
    /// Un recurso del proyecto que lee la etapa falta, está dañado o no tiene el
    /// formato esperado.
    #[error("no se puede leer un recurso del proyecto que necesita la etapa")]
    UnreadableAsset,
    /// Fallo técnico del adaptador.
    #[error("falló el adaptador de la etapa: {0:?}")]
    Adapter(AdapterFailure),
    /// La unidad no puede ejecutarse con las entradas actuales.
    #[error("la etapa rechazó la unidad")]
    Rejected,
    /// El ejecutor terminó con un pánico; el hilo trabajador lo captura para
    /// que la orquestación no se bloquee.
    #[error("la etapa terminó con un pánico")]
    Panicked,
}

/// Recurso producido por una etapa, pendiente de publicación inmutable por
/// el pipeline antes de confirmar la unidad.
#[derive(Clone, PartialEq, Eq)]
pub struct ProducedAsset {
    pub page_id: PageId,
    pub role: AssetRole,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for ProducedAsset {
    /// No muestra los bytes del recurso.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProducedAsset")
            .field("page_id", &self.page_id)
            .field("role", &self.role)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// Resultado de una unidad listo para confirmarse.
///
/// `apply` se ejecuta dentro de la transacción de confirmación, después de
/// publicar y confirmar los recursos producidos. Debe aplicar solo propuestas
/// de dominio mediante los editores de campo; los campos protegidos y las
/// aprobaciones no se tocan.
///
/// **De qué puede depender.** Solo de las entradas que forman la huella de la
/// unidad y de lo que lea en la propia transacción. Si otro cambio avanzó una
/// revisión sin alterar esas entradas, el pipeline repite `apply` sobre el
/// estado nuevo sin volver a ejecutar la etapa; por eso no puede escribir
/// valores calculados con otros datos de [`StageInput`]. Un texto que el
/// editor cambió entretanto se respeta con `propose`, que lo deja intacto.
///
/// **Reconciliación.** `detect` y `panels_order` aplican sus detecciones con
/// [`ChapterWriter::reconcile_regions`] y [`ChapterWriter::reconcile_panels`],
/// que calculan el plan dentro de la transacción (§4.4).
///
/// **Clasificación efectiva.** No escribe `region.kind`: ese campo es una
/// entrada de `bible`, y cambiarlo haría que la biblia dependiera de su propia
/// sugerencia (§5). Declara en [`StageOutcome::result`] un
/// [`UnitResult::CleaningDoubt`], que confirma el tipo guardado en la región y
/// dice si hay duda sobre su limpieza. Un tipo distinto, como el que sugiera la
/// biblia, iría en un [`UnitResult::Digest`]; S5.3 define su formato.
pub trait StageOutcome: Send {
    /// Recursos que el pipeline publicará antes de abrir la transacción de
    /// confirmación. Se publican en el orden devuelto y se pasan a `apply`.
    ///
    /// El orquestador no captura pánicos en este método: los pánicos de
    /// `produced_assets` o `apply` son errores internos del ejecutor y no se
    /// convierten en [`StageError::Panicked`]. Detienen la ejecución;
    /// [`crate::Orchestrator::run_async`] los devuelve como
    /// [`crate::PipelineError::BackgroundTask`] junto con el proyecto.
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        Vec::new()
    }

    /// Resultado de la unidad que no es un recurso ni un campo de una entidad.
    ///
    /// Es lo único, junto con los recursos y los campos escritos, que ven las
    /// etapas que dependen de esta: un [`UnitResult::Digest`] debe resumir
    /// todo lo que leerán. El de una escena (`typeset`) cubre también su base
    /// de arte, limpia u original (§6.6). Si la etapa guarda su resultado en
    /// las entidades, debe devolver [`UnitResult::None`]; un resumen
    /// invalidaría a todos sus consumidores con cada cambio.
    fn result(&self) -> UnitResult {
        UnitResult::None
    }

    /// La etapa omitió la unidad a propósito, por ejemplo una región
    /// `Ignore`. Se guarda como `Skipped`, que no queda pendiente.
    fn is_skipped(&self) -> bool {
        false
    }

    /// Aplica los cambios de dominio dentro de la transacción. El pipeline
    /// confirma los recursos y guarda el estado y la huella de la unidad en
    /// la misma transacción.
    ///
    /// Como en [`StageOutcome::produced_assets`], un pánico en `apply` no se
    /// captura como [`StageError::Panicked`]; debe devolverse un
    /// [`StoreError`] para revertir la transacción. Un error atribuible al
    /// contenido propuesto ([`musubi_store::ErrorOrigin::Content`]) deja la
    /// unidad `Failed` y la ejecución sigue; un fallo del almacén la detiene.
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        published: &[PublishedAsset],
    ) -> Result<(), StoreError>;
}

/// Resultado sin cambios de dominio ni recursos.
pub struct NoopOutcome;

impl StageOutcome for NoopOutcome {
    fn apply(
        &self,
        _writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        Ok(())
    }
}

/// Resultado de una dependencia directa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyResult {
    pub key: UnitKey,
    /// El resultado corresponde a las entradas actuales. Solo la
    /// clasificación efectiva recibe uno que no lo está: el de la biblia
    /// anterior. No puede aplicar sus sugerencias, pero si señalaban arte
    /// protegido debe declarar una duda sobre la limpieza, que conserva los
    /// píxeles (§5). Sus recursos pueden faltar.
    pub current: bool,
    pub outputs: Vec<AssetRef>,
    pub result: UnitResult,
}

/// Datos del dominio que recibe un ejecutor fuera de toda transacción.
///
/// No incluye el almacén. De los recursos solo da a cualquier ejecutor la imagen
/// de trabajo de una página ([`StageInput::page_image`]). `cancel` permite a un ejecutor largo
/// detenerse antes de terminar.
pub struct StageInput<'a> {
    pub unit: &'a UnitKey,
    pub input_key: Fingerprint,
    pub chapter: &'a ChapterContent,
    /// Conflictos de reconciliación persistidos por página (§4.4). Son
    /// informativos: `reconcile_regions` y `reconcile_panels` leen los
    /// vigentes dentro de la transacción.
    pub conflicts: &'a BTreeMap<PageId, PageConflicts>,
    pub series: &'a SeriesSnapshot,
    pub config: &'a PipelineConfig,
    /// Salidas y resultados de las dependencias directas. Una que falta no
    /// está vigente: la etapa trabaja sin ella (§5 «modo local»). La
    /// clasificación efectiva recibe además la biblia obsoleta, marcada en
    /// [`DependencyResult::current`]; si falta, nunca hubo ninguna.
    pub dependencies: &'a [DependencyResult],
    pub cancel: &'a CancellationToken,
    /// Autorización remota vigente. Es `None` en toda etapa local y en las
    /// remotas sin consentimiento válido para el destino y las modalidades
    /// efectivas de [`PipelineConfig`]. Solo permite imágenes si la
    /// configuración las adjunta.
    pub authorization: Option<&'a RemoteAuthorization>,
    /// Qué hacer con cada región de la página. Solo lo recibe `clean`, y es lo mismo que
    /// entró en la huella de la unidad.
    pub(crate) cleaning: &'a [(RegionId, Cleaning)],
    pub(crate) images: &'a PageImages,
}

impl StageInput<'_> {
    /// Imagen de trabajo de una página del capítulo, en gris o RGB de 8 bits y
    /// con las dimensiones de la página.
    ///
    /// Se lee al pedirla y las unidades de una misma página la comparten: no hay
    /// que retenerla más allá de `execute`, ni la de una página mientras se usa
    /// otra.
    pub fn page_image(&self, page: PageId) -> Result<Arc<OwnedImage>, StageError> {
        self.check_cancelled()?;
        let page = self
            .chapter
            .pages
            .iter()
            .find(|content| content.page.id() == page)
            .ok_or(StageError::Rejected)?;
        Ok(self.images.get(&page.page)?)
    }

    /// Bytes de otro recurso, de hasta `max_bytes`, que coinciden con su huella.
    /// Debe ser uno que entre en la huella de la unidad.
    pub(crate) fn asset(&self, asset: &AssetRef, max_bytes: u64) -> Result<Vec<u8>, StageError> {
        self.check_cancelled()?;
        self.images.read(asset, max_bytes).map_err(|error| {
            tracing::debug!(role = ?asset.role, %error, "no se pudo leer un recurso");
            StageError::UnreadableAsset
        })
    }

    /// Para comprobar la cancelación entre dos pasos largos.
    pub fn check_cancelled(&self) -> Result<(), StageError> {
        if self.cancel.is_cancelled() {
            Err(StageError::Interrupted)
        } else {
            Ok(())
        }
    }

    /// Contexto con el que `translate` propone sus respuestas: glosario, guía,
    /// idioma de destino y la biblia que recibe la unidad.
    pub fn translation_context(&self) -> TranslationContext {
        let bible = self
            .dependencies
            .iter()
            .find(|dependency| dependency.key.stage == StageKind::Bible)
            .map(|bible| (bible.outputs.as_slice(), bible.result));
        TranslationContext::new(Settings::new(&self.chapter.chapter, self.series, bible))
    }
}

/// Ejecutor de una etapa.
///
/// `StageKind::is_remote` es la única fuente de verdad sobre qué etapas
/// requieren consentimiento y registro previo del intento incierto.
pub trait StageDriver: Send + Sync {
    fn stage(&self) -> StageKind;

    /// Ejecuta una unidad fuera de transacción. Puede devolver recursos en
    /// [`StageOutcome::produced_assets`] y propuestas que se aplican después.
    ///
    /// Contrato de pánicos: el hilo trabajador captura con
    /// `catch_unwind` un pánico lanzado por `execute` y lo convierte en
    /// [`StageError::Panicked`], que se trata como fallo técnico de la etapa
    /// (la unidad local queda `Failed` o la remota `Uncertain`). Los pánicos
    /// en [`StageOutcome::produced_assets`] o [`StageOutcome::apply`] detienen
    /// la ejecución.
    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError>;

    /// Por qué no se puede usar el modelo de la etapa en un capítulo de ese idioma, para
    /// explicar un [`StageError::ModelUnavailable`]. No carga nada.
    fn model_failure(&self, _language: SourceLanguage) -> Option<ModelFailure> {
        None
    }
}

/// Registro de ejecutores por etapa, del lector de sus escenas y del adaptador
/// de ingesta. Se comparte mediante `Arc`.
#[derive(Clone)]
pub struct StageRegistry {
    drivers: BTreeMap<StageKind, Arc<dyn StageDriver>>,
    scene_reader: Option<Arc<dyn SceneReader>>,
    inpainter: Option<Arc<dyn Inpainter>>,
    ingestor: Arc<dyn Ingestor>,
}

impl Default for StageRegistry {
    fn default() -> Self {
        Self {
            drivers: BTreeMap::new(),
            scene_reader: None,
            inpainter: None,
            ingestor: Arc::new(LocalIngestor::default()),
        }
    }
}

impl StageRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<D>(&mut self, driver: D) -> &mut Self
    where
        D: StageDriver + 'static,
    {
        let stage = driver.stage();
        let driver: Arc<dyn StageDriver> = Arc::new(driver);
        self.drivers.insert(stage, driver);
        self
    }

    pub fn register_shared(&mut self, driver: Arc<dyn StageDriver>) -> &mut Self {
        let stage = driver.stage();
        self.drivers.insert(stage, driver);
        self
    }

    pub fn driver(&self, stage: StageKind) -> Option<&Arc<dyn StageDriver>> {
        self.drivers.get(&stage)
    }

    /// Lector de la salida de `typeset`. Sin él no se puede aprobar nada.
    pub fn register_scene_reader(&mut self, reader: Arc<dyn SceneReader>) -> &mut Self {
        self.scene_reader = Some(reader);
        self
    }

    pub fn scene_reader(&self) -> Option<&dyn SceneReader> {
        self.scene_reader.as_deref()
    }

    /// Relleno de las zonas que marca el editor ([`crate::Orchestrator::fill_zone`]).
    pub fn register_inpainter(&mut self, inpainter: Arc<dyn Inpainter>) -> &mut Self {
        self.inpainter = Some(inpainter);
        self
    }

    pub fn inpainter(&self) -> Option<&dyn Inpainter> {
        self.inpainter.as_deref()
    }

    /// Sustituye el adaptador con el que se importan las páginas.
    pub fn register_ingestor(&mut self, ingestor: Arc<dyn Ingestor>) -> &mut Self {
        self.ingestor = ingestor;
        self
    }

    /// Adaptador de ingesta. Si no se registró otro, uno que lee carpetas y no
    /// tiene la biblioteca con la que se leen los PDF.
    pub fn ingestor(&self) -> &dyn Ingestor {
        self.ingestor.as_ref()
    }

    /// No hay ningún ejecutor registrado.
    pub fn is_empty(&self) -> bool {
        self.drivers.is_empty()
    }
}

impl fmt::Debug for StageRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.drivers.keys()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stage_has_its_own_name() {
        for (stage, name) in STAGE_NAMES {
            assert_eq!(stage_name(stage), name);
            assert_eq!(stage_from_name(name), Some(stage));
            assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
        assert_eq!(stage_from_name("Detect"), None);
    }
}
