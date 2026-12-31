//! Proyecto de trabajo y etapas sintéticas para las pruebas de la CLI. Las
//! etapas entran por la misma [`Session`] que usa el binario.

// Cada binario de pruebas usa solo una parte de este módulo.
#![allow(dead_code)]

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use musubi_cli::{Locations, Session, command, execute};
use musubi_pipeline::{
    AutomaticProvenance, CancellationToken, ChapterWriter, ConcurrencyLimits, CulturalNote,
    DraftLabel, EditorialText, Ingestor, ModelFailure, NoteAnchor, NoteDisposition, NoteId,
    Orchestrator, PageContent, PageId, PipelineConfig, Proposal, PublishedAsset, Rect,
    RegionDetection, RegionGeometry, RegionId, RegionKind, SourceLanguage, StageDriver, StageError,
    StageInput, StageKind, StageOutcome, StoreError, SystemIdGenerator, Tracked, UnitScope,
};

/// Textos y nombres que ningún mensaje, informe ni resumen puede mostrar.
pub const SCRIPT: &str = "guion-centinela";
pub const TRANSLATION: &str = "traduccion-centinela";
pub const NOTE: &str = "nota-centinela";
pub const FILE: &str = "archivo-centinela";
pub const FOLDER: &str = "carpeta-centinela";
pub const DESK: &str = "escritorio-centinela";

pub const PAGES: usize = 3;

/// Etapas del registro sintético.
pub const STAGES: [StageKind; 6] = [
    StageKind::Detect,
    StageKind::BubbleSeg,
    StageKind::PanelsOrder,
    StageKind::Classify,
    StageKind::Ocr,
    StageKind::EffectiveClassification,
];

/// Lo que ocurre antes de ejecutar una unidad.
pub type Before = Arc<dyn Fn(&StageInput<'_>) -> Result<(), StageError> + Send + Sync>;

/// Unidades ejecutadas, con su etapa.
pub type Log = Arc<Mutex<Vec<(StageKind, String)>>>;

struct SyntheticStage {
    stage: StageKind,
    before: Before,
    log: Log,
    model_failure: Option<ModelFailure>,
}

impl StageDriver for SyntheticStage {
    fn stage(&self) -> StageKind {
        self.stage
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        (self.before)(input)?;
        let scope = format!("{:?}", input.unit.scope);
        self.log.lock().unwrap().push((self.stage, scope));
        Ok(Box::new(match (&input.unit.scope, self.stage) {
            (UnitScope::Page(page), StageKind::Detect) => Outcome::Region(*page),
            (UnitScope::Region(region), StageKind::Ocr) => {
                Outcome::Texts(*region, input.chapter.chapter.id)
            }
            _ => Outcome::Nothing,
        }))
    }

    fn model_failure(&self, _: SourceLanguage) -> Option<ModelFailure> {
        self.model_failure.clone()
    }
}

enum Outcome {
    /// Un globo en la página.
    Region(PageId),
    /// Guion, traducción y nota de la región.
    Texts(RegionId, musubi_pipeline::ChapterId),
    Nothing,
}

fn proposal<T>(value: T) -> Proposal<T> {
    Proposal::new(value, AutomaticProvenance::Model)
}

fn text(value: &str) -> Proposal<EditorialText> {
    proposal(EditorialText::new(value.to_owned()))
}

impl StageOutcome for Outcome {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        match self {
            Self::Region(page) => {
                let bbox = Rect::new(20.0, 20.0, 60.0, 40.0).unwrap();
                let detection = RegionDetection {
                    geometry: proposal(RegionGeometry::from_bbox(bbox)),
                    kind: proposal(RegionKind::DialogueBubble),
                };
                writer.reconcile_regions(*page, vec![detection], &mut SystemIdGenerator::new()?)?;
            }
            Self::Texts(region, chapter) => {
                writer.update_region(*region, |region| {
                    let _ = region.source_text_mut().propose(text(SCRIPT));
                    let _ = region.translation_mut().propose(text(TRANSLATION));
                    Ok(())
                })?;
                let anchor = NoteAnchor::Background { region_id: *region };
                writer.put_note(&CulturalNote::new(
                    NoteId::generate(&mut SystemIdGenerator::new()?),
                    *chapter,
                    *region,
                    Tracked::from_proposal(text(NOTE)),
                    Tracked::from_proposal(text(NOTE)),
                    Tracked::from_proposal(proposal(anchor)),
                    Tracked::from_proposal(proposal(NoteDisposition::Included)),
                )?)?;
            }
            Self::Nothing => {}
        }
        Ok(())
    }
}

/// Resuelve una ruta de un disco. Con cualquier otra falla la prueba: podría
/// consultar un servidor.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    assert!(
        !cfg!(windows) || text.get(1..2) == Some(":"),
        "no debe consultarse una ruta que no es de un disco"
    );
    fs::canonicalize(path)
}

/// Enlace a una carpeta: unión en Windows, porque no requiere privilegios.
pub fn link_folder(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Quita solo el enlace.
pub fn remove_link(link: &Path) {
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
}

/// Salida de un comando, que puede estar cerrada.
struct Sink {
    closed: bool,
    text: Vec<u8>,
}

impl io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.text.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Resultado de un comando.
#[derive(Debug)]
pub struct Output {
    pub code: i32,
    pub out: String,
    pub err: String,
}

/// Carpeta de trabajo con páginas de entrada.
pub struct Workspace {
    directory: tempfile::TempDir,
    pub log: Log,
    pub cancel: CancellationToken,
    pub before: Before,
    pub stages: Vec<StageKind>,
    /// Causa que da una etapa cuando `before` dice que le falta el modelo.
    pub model_failure: Option<ModelFailure>,
    /// Sustituye al adaptador de carpetas.
    pub ingestor: Option<Arc<dyn Ingestor>>,
    pub synced: Vec<PathBuf>,
    /// Nadie lee la salida estándar ni la de error.
    pub closed: bool,
}

impl Workspace {
    pub fn new() -> Self {
        let directory = tempfile::Builder::new().prefix(DESK).tempdir().unwrap();
        let workspace = Self {
            directory,
            log: Log::default(),
            cancel: CancellationToken::new(),
            before: Arc::new(|_| Ok(())),
            stages: STAGES.to_vec(),
            model_failure: None,
            ingestor: None,
            synced: Vec::new(),
            closed: false,
        };
        fs::create_dir_all(workspace.input()).unwrap();
        for page in 1..=PAGES {
            let path = workspace.input().join(format!("{FILE}-{page}.png"));
            write_png(&path, 100 + page as u32, 80);
        }
        workspace
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    pub fn input(&self) -> PathBuf {
        self.path(FOLDER)
    }

    pub fn project(&self) -> PathBuf {
        self.path(&format!("{FOLDER}.musubi"))
    }

    pub fn report(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.path("informe.json")).unwrap()).unwrap()
    }

    /// Todo lo que hay en la carpeta de trabajo, con su tamaño.
    pub fn tree(&self) -> Vec<(PathBuf, u64)> {
        let mut found = Vec::new();
        let mut folders = vec![self.directory.path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let metadata = entry.metadata().unwrap();
                if metadata.is_dir() {
                    folders.push(entry.path());
                }
                found.push((entry.path(), metadata.len()));
            }
        }
        found.sort();
        found
    }

    /// Opciones que crean el proyecto.
    pub fn create(&self) -> Vec<OsString> {
        let mut arguments = self.resume();
        arguments.extend([
            "--input".into(),
            self.input().into(),
            "--lang".into(),
            "ja".into(),
            "--target".into(),
            "es-419".into(),
        ]);
        arguments
    }

    /// Opciones que solo reanudan.
    pub fn resume(&self) -> Vec<OsString> {
        vec!["run".into(), "--project".into(), self.project().into()]
    }

    pub fn musubi(&self, arguments: &[OsString]) -> Output {
        self.musubi_with(arguments, &|_| Vec::new())
    }

    /// Interpreta y ejecuta una orden como el binario, con las etapas
    /// sintéticas.
    pub fn musubi_with(
        &self,
        arguments: &[OsString],
        labels: &dyn Fn(&PageContent) -> Vec<DraftLabel>,
    ) -> Output {
        let program = OsString::from("musubi");
        let matches = match command().try_get_matches_from([&program].into_iter().chain(arguments))
        {
            Ok(matches) => matches,
            Err(error) => {
                return Output {
                    code: error.exit_code(),
                    out: String::new(),
                    err: error.to_string(),
                };
            }
        };
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
        if let Some(ingestor) = &self.ingestor {
            orchestrator.register_ingestor(Arc::clone(ingestor));
        }
        for stage in &self.stages {
            orchestrator.register(SyntheticStage {
                stage: *stage,
                before: Arc::clone(&self.before),
                log: Arc::clone(&self.log),
                model_failure: self.model_failure.clone(),
            });
        }
        let [mut out, mut err] = [(); 2].map(|()| Sink {
            closed: self.closed,
            text: Vec::new(),
        });
        let exit = execute(
            &matches,
            &mut Session {
                orchestrator,
                labels,
                cancel: self.cancel.clone(),
                locations: Locations::new(self.synced.clone(), canonicalize),
                temporary: self.path("temporal"),
                out: &mut out,
                err: &mut err,
            },
        );
        Output {
            code: exit.expect("un comando de proyecto").code().into(),
            out: String::from_utf8(out.text).unwrap(),
            err: String::from_utf8(err.text).unwrap(),
        }
    }

    /// Vacía el registro de unidades ejecutadas.
    pub fn take_log(&self) -> Vec<(StageKind, String)> {
        std::mem::take(&mut self.log.lock().unwrap())
    }
}

/// Añade opciones a una orden.
pub fn with(mut arguments: Vec<OsString>, more: &[&str]) -> Vec<OsString> {
    arguments.extend(more.iter().map(OsString::from));
    arguments
}

pub fn with_path(mut arguments: Vec<OsString>, option: &str, path: PathBuf) -> Vec<OsString> {
    arguments.extend([option.into(), path.into()]);
    arguments
}

pub fn write_png(path: &Path, width: u32, height: u32) {
    let mut encoder = png::Encoder::new(File::create(path).unwrap(), width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels = vec![200; (width * height) as usize];
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
}

/// Deja un proyecto como si la importación se hubiera cortado: con su serie,
/// pero sin páginas.
pub fn drop_pages(root: &Path) {
    let project = musubi_pipeline::open_project(root).unwrap();
    let chapter = project.chapter().unwrap();
    let series = project.applied_series().unwrap();
    drop(project);
    remove_project(root);
    musubi_pipeline::Project::create(root, &chapter, &series).unwrap();
}

/// Borra un proyecto, cuyos recursos son de solo lectura.
pub fn remove_project(root: &Path) {
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                make_writable(&path);
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

pub fn make_writable(path: &Path) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions).unwrap();
}
