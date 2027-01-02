//! Entradas de la orquestación compartida por la CLI y Desktop (§3.2, §5,
//! §6.7).
//!
//! [`Orchestrator::run_blocking`] es el motor bloqueante que usa la CLI y que
//! [`Orchestrator::run_async`] llama dentro de `tokio::task::spawn_blocking`:
//! las lecturas de SQLite, la E/S de archivos y las etapas nunca corren en un
//! trabajador asíncrono.
//!
//! **Invalidación.** Al planificar una etapa se comparan las huellas con los
//! estados persistidos. Los resultados cuya huella cambió o cuyas salidas
//! faltan pasan de `Current` a `Stale`, y vuelven a `Current` si sus entradas
//! recuperan su valor y las salidas siguen ahí. Una omisión se guarda siempre
//! como `Skipped`: deja de estar vigente cuando su huella no coincide. Nada de
//! esto ejecuta una etapa ni llama a un proveedor.
//!
//! **Etapas remotas.** `bible` y `translate` solo se envían con un
//! consentimiento vigente, comprobado antes de cada envío, y como máximo una
//! vez por ejecución. El consentimiento cubre las unidades pendientes; repetir
//! una que ya se envió (obsoleta, con salidas perdidas o incierta) exige
//! pedirlo aparte, porque puede cobrarse otra vez. Antes de cada envío se
//! guarda `Uncertain`, que solo desaparece al confirmar el resultado o con un
//! relanzamiento. Un proyecto admite una sola ejecución remota a la vez.
//!
//! **Ediciones.** Los comandos del editor, el historial y la aprobación están
//! en [`crate::editorial`]. Cada confirmación de una unidad aplica los mismos
//! efectos derivados que un comando: marca los campos obsoletos y retira las
//! revisiones afectadas. Ninguna huella lee esas marcas, salvo la de `export`,
//! así que no provocan trabajo.
//!
//! **Intervalo.** [`RunOptions::from`] y [`RunOptions::until`] limitan las
//! etapas que se planifican, ejecutan o envían. Antes de empezar se comprueba
//! que la primera etapa tenga vigentes las entradas que esta ejecución no va a
//! producir; si falta alguna, no se cambia nada. Lo vigente se reutiliza
//! también dentro del intervalo. `ingest` es un extremo válido, pero aquí no se
//! ejecuta: sus unidades las escribe [`Orchestrator::import_project`].
//!
//! **Importación.** Un proyecto con páginas por importar no se ejecuta (§6.3).
//!
//! **Cancelación.** El token impide admitir unidades nuevas y descarta los
//! resultados que terminen después. Las unidades ya confirmadas se conservan.

use std::collections::BTreeSet;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use musubi_domain::stages::ingest::Ingestor;
use musubi_domain::stages::vision::Inpainter;
use musubi_domain::{SourceLanguage, StageKind};
use musubi_store::Project;
use musubi_vision::{
    ClassicBubbleSegmenter, ClassicPanelDetector, HeuristicClassifier, InferenceConfig,
};

use crate::PipelineError;
use crate::authorization::AuthorizationHandle;
use crate::bubble_seg::BubbleSegStage;
use crate::cancel::CancellationToken;
use crate::classify::ClassifyStage;
use crate::config::PipelineConfig;
use crate::editorial::SceneReader;
use crate::effective_classification::EffectiveClassificationStage;
use crate::fingerprint::{STAGE_ORDER, compute_plan};
use crate::import::check_no_missing_pages;
use crate::interval::check_options;
use crate::models::{
    InstalledClean, InstalledDetect, InstalledOcr, ModelFailure, ModelFiles, ModelFolder,
};
use crate::panels_order::PanelsOrderStage;
use crate::progress::ProgressSink;
use crate::report::RunReport;
use crate::run::Run;
use crate::stages::{StageDriver, StageRegistry};
use crate::unit::{UnitKey, UnitPlan};
use crate::view::{ChapterSnapshot, ChapterView};

/// Opciones de una ejecución.
#[derive(Clone, Default)]
pub struct RunOptions {
    /// Limita la ejecución al trabajo local: no se despachan etapas remotas
    /// (`bible` y `translate`).
    pub local_only: bool,
    /// Consentimiento para llamadas remotas (§6.5). Se puede revocar mientras
    /// dura la ejecución. Autoriza a enviar las unidades pendientes; las que
    /// ya se enviaron exigen además una de las opciones de relanzamiento.
    pub authorization: Option<AuthorizationHandle>,
    /// Relanza todas las unidades remotas en estado `Uncertain`.
    pub relaunch_uncertain: bool,
    /// Relanza todas las unidades remotas obsoletas o con salidas perdidas.
    pub relaunch_stale: bool,
    /// Relanza unidades remotas concretas, inciertas u obsoletas.
    pub relaunch: BTreeSet<UnitKey>,
    /// Primera etapa que se puede ejecutar. Sus entradas anteriores deben
    /// estar vigentes.
    pub from: Option<StageKind>,
    /// Última etapa que se puede ejecutar.
    pub until: Option<StageKind>,
    /// Señal de cancelación cooperativa.
    pub cancel: CancellationToken,
}

impl fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("local_only", &self.local_only)
            .field("authorization", &self.authorization)
            .field("relaunch_uncertain", &self.relaunch_uncertain)
            .field("relaunch_stale", &self.relaunch_stale)
            .field("relaunch", &self.relaunch.len())
            .field("from", &self.from)
            .field("until", &self.until)
            .field("cancel", &self.cancel)
            .finish()
    }
}

impl RunOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn local_only() -> Self {
        Self {
            local_only: true,
            ..Self::default()
        }
    }

    pub fn with_authorization(mut self, authorization: impl Into<AuthorizationHandle>) -> Self {
        self.authorization = Some(authorization.into());
        self
    }

    pub fn relaunch_uncertain(mut self) -> Self {
        self.relaunch_uncertain = true;
        self
    }

    pub fn relaunch_stale(mut self) -> Self {
        self.relaunch_stale = true;
        self
    }

    pub fn relaunch(mut self, key: UnitKey) -> Self {
        self.relaunch.insert(key);
        self
    }

    /// Limita la ejecución a las etapas de `from` a `until`, ambas incluidas.
    pub fn between(mut self, from: Option<StageKind>, until: Option<StageKind>) -> Self {
        self.from = from;
        self.until = until;
        self
    }

    /// La etapa está dentro del intervalo.
    pub fn includes(&self, stage: StageKind) -> bool {
        self.from.is_none_or(|from| from <= stage) && self.until.is_none_or(|until| stage <= until)
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

/// Planifica el capítulo actual de un proyecto abierto sin modificar nada.
/// Comprueba que las salidas de las unidades con resultado sigan presentes y
/// válidas.
pub fn plan_project(
    project: &Project,
    config: &PipelineConfig,
) -> Result<Vec<UnitPlan>, PipelineError> {
    let view = ChapterView::load(project)?;
    let ChapterSnapshot {
        content, series, ..
    } = &*view.snapshot;
    Ok(compute_plan(content, series, config, &view.states))
}

/// Orquestador compartido entre la CLI y Desktop.
#[derive(Clone)]
pub struct Orchestrator {
    config: PipelineConfig,
    registry: StageRegistry,
}

impl Orchestrator {
    pub fn new(config: PipelineConfig) -> Self {
        Self {
            config,
            registry: StageRegistry::new(),
        }
    }

    pub fn with_registry(config: PipelineConfig, registry: StageRegistry) -> Self {
        Self { config, registry }
    }

    pub fn config(&self) -> &PipelineConfig {
        &self.config
    }

    pub fn registry(&self) -> &StageRegistry {
        &self.registry
    }

    pub fn register<D>(&mut self, driver: D) -> &mut Self
    where
        D: StageDriver + 'static,
    {
        self.registry.register(driver);
        self
    }

    pub fn register_shared(&mut self, driver: Arc<dyn StageDriver>) -> &mut Self {
        self.registry.register_shared(driver);
        self
    }

    pub fn register_scene_reader(&mut self, reader: Arc<dyn SceneReader>) -> &mut Self {
        self.registry.register_scene_reader(reader);
        self
    }

    /// Relleno de las zonas que marca el editor ([`Self::fill_zone`]).
    pub fn register_inpainter(&mut self, inpainter: Arc<dyn Inpainter>) -> &mut Self {
        self.registry.register_inpainter(inpainter);
        self
    }

    pub fn register_ingestor(&mut self, ingestor: Arc<dyn Ingestor>) -> &mut Self {
        self.registry.register_ingestor(ingestor);
        self
    }

    /// Registra `detect` y `clean`, con los ajustes de esta configuración, y `ocr`, con un
    /// lector por idioma, todos con los modelos instalados. El relleno de `clean` es también
    /// el de las zonas que marca el editor.
    ///
    /// No abre los archivos ni comprueba que estén: si faltan o no sirven los que
    /// necesita una unidad, termina en [`crate::UnitOutcome::ModelUnavailable`] y
    /// [`Self::model_failure`] dice por qué. Los del lector de otro idioma no afectan, y el
    /// del relleno, solo a las páginas que lo necesitan.
    pub fn register_models(&mut self, files: ModelFiles) -> &mut Self {
        let ModelFiles {
            library,
            detector,
            inpainter,
            ocr,
        } = files;
        let inference = InferenceConfig::new(library);
        let detect = InstalledDetect::new(inference.clone(), detector, *self.config.detection());
        let clean = InstalledClean::new(inference.clone(), inpainter, *self.config.inpaint());
        self.register_inpainter(clean.inpainter())
            .register(detect)
            .register(clean)
            .register(InstalledOcr::new(inference, ocr))
    }

    /// Registra `bubble_seg`. No necesita ningún archivo instalado.
    pub fn register_bubble_segmenter(&mut self) -> &mut Self {
        self.register(BubbleSegStage::new(Arc::new(ClassicBubbleSegmenter)))
    }

    /// Registra `panels_order`. No necesita ningún archivo instalado.
    pub fn register_panel_detector(&mut self) -> &mut Self {
        self.register(PanelsOrderStage::new(Arc::new(ClassicPanelDetector)))
    }

    /// Registra `classify` y la clasificación efectiva, que lee su resultado.
    /// Tampoco necesitan ningún archivo.
    pub fn register_classifier(&mut self) -> &mut Self {
        self.register(ClassifyStage::new(Arc::new(HeuristicClassifier)))
            .register(EffectiveClassificationStage)
    }

    /// Registra todas las etapas locales que existen, con los modelos de `models`.
    /// Es lo que ejecutan la CLI y Desktop.
    pub fn register_local_stages(&mut self, models: &ModelFolder) -> &mut Self {
        self.register_models(models.files())
            .register_bubble_segmenter()
            .register_panel_detector()
            .register_classifier()
    }

    /// Por qué no se puede usar el modelo de una etapa en un capítulo de ese idioma, si
    /// su ejecutor lo sabe.
    pub fn model_failure(
        &self,
        stage: StageKind,
        language: SourceLanguage,
    ) -> Option<ModelFailure> {
        self.registry.driver(stage)?.model_failure(language)
    }

    /// Planifica el proyecto sin ejecutar ninguna unidad.
    pub fn plan(&self, project: &Project) -> Result<Vec<UnitPlan>, PipelineError> {
        plan_project(project, &self.config)
    }

    /// Etapas que esta configuración no puede ejecutar, en su orden. La
    /// importación hace el trabajo de `Ingest` y no cuenta.
    pub fn unavailable_stages(&self) -> Vec<StageKind> {
        STAGE_ORDER
            .into_iter()
            .filter(|stage| *stage == StageKind::Export || self.registry.driver(*stage).is_none())
            .collect()
    }

    /// Comprueba las opciones que no dependen del proyecto, para poder
    /// rechazarlas antes de crearlo. [`Self::run_blocking`] las comprueba
    /// siempre.
    pub fn check_options(&self, options: &RunOptions) -> Result<(), PipelineError> {
        Ok(check_options(options, &self.registry)?)
    }

    /// Entrada bloqueante compartida por la CLI y por la entrada asíncrona.
    ///
    /// Con autorización y algún ejecutor remoto dentro del intervalo reserva el
    /// proyecto mientras dura: si ya hay otra ejecución remota, falla con
    /// [`musubi_store::StoreError::RemoteRunInProgress`] sin ejecutar nada.
    ///
    /// Si quedan páginas por importar falla con
    /// [`PipelineError::IncompleteImport`], y si a la primera etapa del
    /// intervalo le faltan entradas, con [`PipelineError::MissingInputs`]. En
    /// los dos casos no cambia nada.
    pub fn run_blocking(
        &self,
        project: &mut Project,
        options: &RunOptions,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<RunReport, PipelineError> {
        self.check_options(options)?;
        check_no_missing_pages(project)?;
        let has_remote_driver = [StageKind::Bible, StageKind::Translate]
            .into_iter()
            .any(|stage| options.includes(stage) && self.registry.driver(stage).is_some());
        let _remote_run = (options.authorization.is_some() && has_remote_driver)
            .then(|| project.begin_remote_run())
            .transpose()?;
        let mut run = Run::new(project, &self.config, &self.registry, options, progress)?;
        run.check_interval()?;
        run.settle_reviews()?;
        let settled = run.revision();
        for stage in STAGE_ORDER
            .into_iter()
            .filter(|stage| options.includes(*stage))
        {
            if let Some(driver) = self.registry.driver(stage) {
                run.stage(stage, driver)?;
            }
        }
        run.settle_since(settled)?;
        Ok(run.finish())
    }

    /// Entrada asíncrona para Desktop. El motor bloqueante se ejecuta en
    /// `tokio::task::spawn_blocking` para no ocupar el trabajador asíncrono.
    ///
    /// Devuelve el proyecto junto al resultado de la ejecución, también si
    /// falló. El error exterior solo aparece si el entorno asíncrono descartó
    /// la tarea sin ejecutarla.
    ///
    /// Soltar el futuro cancela la ejecución: el motor termina en segundo
    /// plano sin confirmar nada más y cierra el proyecto.
    pub async fn run_async(
        &self,
        project: Project,
        options: RunOptions,
        progress: Option<Arc<dyn ProgressSink>>,
    ) -> Result<(Project, Result<RunReport, PipelineError>), PipelineError> {
        let orchestrator = self.clone();
        let mut on_drop = CancelOnDrop(Some(options.cancellation()));
        let handle = tokio::task::spawn_blocking(move || {
            let mut project = project;
            // Un pánico no debe perder el proyecto: SQLite ya revirtió la
            // transacción que estuviera abierta.
            let result = catch_unwind(AssertUnwindSafe(|| {
                orchestrator.run_blocking(&mut project, &options, progress.as_deref())
            }))
            .unwrap_or(Err(PipelineError::BackgroundTask));
            (project, result)
        });
        let joined = handle.await;
        on_drop.0 = None;
        joined.map_err(|_| PipelineError::BackgroundTask)
    }
}

/// Cancela el token si se suelta antes de desarmarlo.
struct CancelOnDrop(Option<CancellationToken>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(token) = &self.0 {
            token.cancel();
        }
    }
}
