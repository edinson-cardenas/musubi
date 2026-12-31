//! Importación por páginas: formatos, fallos, reintentos, cancelación, límite
//! de páginas a la vez e importaciones simultáneas (S2.1; §5, §6.3).

mod support;

use std::fs;
use std::io::Cursor;
use std::thread;

use image::{DynamicImage, GrayImage, ImageFormat, Luma, Rgb, RgbImage};
use musubi_domain::stages::ingest::{
    IngestError, IngestRequest, IngestedPage, Ingestor, OpenedSource, PageFailure, PageNotices,
    SourcePage, UnsupportedVariant,
};
use musubi_pipeline::{
    ImportProgress, ImportSlot, ImportState, ImportedProject, InputPage, LocalIngestor,
    NoticedPage, ProjectMismatch, ProjectSummary, export_draft, open_project, project_languages,
    resume_project,
};
use musubi_store::{CheckDepth, PROJECT_DATABASE, SystemIdGenerator, sha256};
use support::*;

/// Plazo de las esperas entre hilos.
const WAIT: Duration = Duration::from_secs(30);

const DAMAGED: PageFailure = PageFailure::Damaged(AdapterFailure::InvalidData);

/// Carpeta de trabajo con las páginas que se indiquen.
struct Desk {
    directory: tempfile::TempDir,
    request: ImportRequest,
}

/// Lo que ocurre antes y después de leer una página, por su índice.
type Hook = Box<dyn Fn(u32) + Send + Sync>;

/// Adaptador de carpetas que recuerda qué páginas lee y permite actuar entre
/// medias.
struct Observed {
    enumerated: Box<dyn Fn() + Send + Sync>,
    before: Hook,
    after: Hook,
    loaded: Mutex<Vec<u32>>,
}

impl Observed {
    fn new() -> Self {
        Self {
            enumerated: Box::new(|| {}),
            before: Box::new(|_| {}),
            after: Box::new(|_| {}),
            loaded: Mutex::default(),
        }
    }

    fn before(before: impl Fn(u32) + Send + Sync + 'static) -> Self {
        Self {
            before: Box::new(before),
            ..Self::new()
        }
    }

    fn after(after: impl Fn(u32) + Send + Sync + 'static) -> Self {
        Self {
            after: Box::new(after),
            ..Self::new()
        }
    }

    /// Números de las páginas leídas, en orden.
    fn pages(&self) -> Vec<u32> {
        let mut pages = self.loaded.lock().unwrap().clone();
        pages.sort_unstable();
        pages.iter().map(|index| index + 1).collect()
    }
}

/// Carpeta abierta por [`Observed`].
struct ObservedSource {
    observed: Arc<Observed>,
    folder: Box<dyn OpenedSource>,
}

/// [`Observed`] compartido con la prueba.
struct Shared(Arc<Observed>);

impl Ingestor for Shared {
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        let folder = LocalIngestor::default().open(request, cancelled);
        (self.0.enumerated)();
        Ok(Box::new(ObservedSource {
            observed: Arc::clone(&self.0),
            folder: folder?,
        }))
    }
}

impl OpenedSource for ObservedSource {
    fn pages(&self) -> &[SourcePage] {
        self.folder.pages()
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        self.folder.document_fingerprint()
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        self.observed.loaded.lock().unwrap().push(page.index);
        (self.observed.before)(page.index);
        let result = self.folder.load(page);
        (self.observed.after)(page.index);
        result
    }
}

impl Desk {
    fn new(files: &[(&str, Vec<u8>)]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("entrada");
        fs::create_dir(&input).unwrap();
        for (name, bytes) in files {
            fs::write(input.join(name), bytes).unwrap();
        }
        let request = ImportRequest {
            project: directory.path().join("cap01.musubi"),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        Self { directory, request }
    }

    /// Cuatro páginas grises, cada una con su ancho; `damaged` son los números
    /// de las que están cortadas.
    fn numbered(damaged: &[u32]) -> Self {
        let desk = Self::new(&[]);
        for number in 1..=4 {
            desk.write(number, &page(number));
            if damaged.contains(&number) {
                desk.damage(number);
            }
        }
        desk
    }

    fn file(&self, number: u32) -> PathBuf {
        self.request.input.join(format!("{number}.png"))
    }

    fn write(&self, number: u32, bytes: &[u8]) {
        fs::write(self.file(number), bytes).unwrap();
    }

    fn damage(&self, number: u32) {
        let whole = page(number);
        self.write(number, &whole[..whole.len() / 2]);
    }

    fn import(&self) -> Result<ImportedProject, PipelineError> {
        import_project(&self.request, &CancellationToken::new())
    }

    fn import_with(
        &self,
        ingestor: &Arc<Observed>,
        pages_in_flight: usize,
        cancel: &CancellationToken,
    ) -> Result<ImportedProject, PipelineError> {
        importer(ingestor, pages_in_flight).import_project(&self.request, cancel, || {})
    }

    fn open(&self) -> Project {
        open_project(&self.request.project).unwrap()
    }

    fn slots(&self) -> Vec<ImportSlot> {
        self.open().import_slots().unwrap()
    }

    /// Números de las páginas confirmadas.
    fn confirmed(&self) -> Vec<u32> {
        confirmed(&self.slots())
    }

    /// Lo que no puede cambiar si una petición se rechaza.
    fn state(&self) -> (Revisions, Vec<ImportSlot>, Vec<PathBuf>) {
        let project = self.open();
        let files = files(&self.request.project.join("pages"));
        (
            project.revisions().unwrap(),
            project.import_slots().unwrap(),
            files,
        )
    }

    fn summary(&self) -> ProjectSummary {
        Orchestrator::new(PipelineConfig::default())
            .summary(&self.open(), CheckDepth::Full)
            .unwrap()
    }
}

fn importer(ingestor: &Arc<Observed>, pages_in_flight: usize) -> Orchestrator {
    let limits = ConcurrencyLimits::new(pages_in_flight, 8).unwrap();
    let mut orchestrator = Orchestrator::new(PipelineConfig::new(limits));
    orchestrator.register_ingestor(Arc::new(Shared(ingestor.clone())));
    orchestrator
}

/// Página gris reconocible por su ancho y su tono.
fn page(number: u32) -> Vec<u8> {
    png(10 * number, 20, u8::try_from(number).unwrap() * 10)
}

fn confirmed(slots: &[ImportSlot]) -> Vec<u32> {
    let slots = slots.iter().filter(|slot| slot.state.is_confirmed());
    slots.map(|slot| slot.number.get()).collect()
}

/// Archivos de una carpeta y de sus subcarpetas.
fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Páginas que fallaron: número, archivo y motivo.
fn failures(imported: &ImportedProject) -> Vec<(u32, String, PageFailure)> {
    imported
        .failed
        .iter()
        .map(|failed| {
            let file = failed.page.file.to_string_lossy().into_owned();
            (failed.page.number, file, failed.failure)
        })
        .collect()
}

/// Página que se guardó: número, ID, ancho y huella del recurso.
fn stored(project: &Project) -> Vec<(u32, PageId, u32, Fingerprint)> {
    let content = project.load().unwrap().0;
    let mut pages: Vec<_> = content
        .pages
        .iter()
        .map(|page| {
            let page = &page.page;
            (
                page.number().get(),
                page.id(),
                page.dimensions().work().width(),
                page.source().fingerprint,
            )
        })
        .collect();
    pages.sort_by_key(|page| page.0);
    pages
}

fn rejected<T>(result: Result<T, PipelineError>) -> PipelineError {
    match result {
        Ok(_) => panic!("se esperaba un error"),
        Err(error) => error,
    }
}

fn input_page(number: u32) -> InputPage {
    InputPage {
        number,
        file: format!("{number}.png").into(),
        in_pdf: false,
    }
}

/// La página confirmada con ese número ya no es la misma.
fn changed(number: u32) -> ProjectMismatch {
    ProjectMismatch::Page {
        page: input_page(number),
    }
}

/// Espera a que otra conexión confirme `count` páginas.
fn wait_for_confirmed(project: &Path, count: usize) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let slots = open_project(project).unwrap().import_slots().unwrap();
        if confirmed(&slots).len() >= count {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("no se confirmaron {count} páginas");
}

/// PNG con un perfil ICC que no lo es.
fn with_damaged_profile(png: &[u8]) -> Vec<u8> {
    let text = b"no es un perfil";
    let mut data = b"icc\0\0\x78\x01\x01".to_vec();
    let len = u16::try_from(text.len()).unwrap();
    data.extend(len.to_le_bytes());
    data.extend((!len).to_le_bytes());
    data.extend(text);
    let (a, b) = text.iter().fold((1_u32, 0_u32), |(a, b), byte| {
        let a = a + u32::from(*byte);
        (a, b + a)
    });
    data.extend(((b << 16) | a).to_be_bytes());
    // Detrás de la firma y de IHDR.
    let mut found = png[..33].to_vec();
    chunk(&mut found, b"iCCP", &data);
    found.extend(&png[33..]);
    found
}

fn encoded(image: DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

fn gray(width: u32, format: ImageFormat) -> Vec<u8> {
    let image = GrayImage::from_pixel(width, 16, Luma([90]));
    encoded(DynamicImage::ImageLuma8(image), format)
}

fn color(width: u32, format: ImageFormat) -> Vec<u8> {
    let image = RgbImage::from_pixel(width, 16, Rgb([200, 40, 20]));
    encoded(DynamicImage::ImageRgb8(image), format)
}

// ---------------------------------------------------------------------------
// Criterio de cierre

#[test]
fn mixed_formats_with_gaps_are_imported_in_natural_order() {
    // Cada página se reconoce por su ancho.
    let files = [
        ("pag 1.png", gray(16, ImageFormat::Png)),
        ("pag 3.JPG", color(24, ImageFormat::Jpeg)),
        ("pag 07.jpeg", gray(32, ImageFormat::Jpeg)),
        ("pag 20.webp", color(40, ImageFormat::WebP)),
        ("pag 100.png", color(48, ImageFormat::Png)),
        ("pag 101.jfif", gray(56, ImageFormat::Jpeg)),
        ("pag 102.JPE", color(64, ImageFormat::Jpeg)),
    ];
    // La carpeta no los devuelve en ese orden.
    let mut shuffled = files.to_vec();
    shuffled.reverse();
    let desk = Desk::new(&shuffled);
    let imported = desk.import().unwrap();
    assert_eq!(imported.outcome, ImportOutcome::Created);
    assert!(imported.failed.is_empty() && imported.noticed.is_empty());

    let project = imported.project;
    let content = project.load().unwrap().0;
    let slots = project.import_slots().unwrap();
    let units = project.unit_states().unwrap();
    assert_eq!((content.pages.len(), slots.len()), (7, 7));
    for (index, ((_, original), (width, channels))) in files
        .iter()
        .zip([
            (16, 1),
            (24, 3),
            (32, 1),
            (40, 3),
            (48, 3),
            (56, 1),
            (64, 3),
        ])
        .enumerate()
    {
        let page = &content.pages[index].page;
        assert_eq!(page.number().get() as usize, index + 1);
        assert_eq!(page.dimensions().work(), PixelSize::new(width, 16).unwrap());
        assert_eq!(page.resolution(), ResolutionOrigin::Assumed);
        let bytes = project.read_asset(page.source()).unwrap();
        let image = image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
        assert_eq!(image.width(), width);
        assert_eq!(
            image.color().channel_count(),
            channels,
            "página {}",
            index + 1
        );
        // La plaza guarda la huella del archivo, no la del recurso.
        assert_eq!(slots[index].page_id, page.id());
        assert_eq!(
            slots[index].state,
            ImportState::Confirmed {
                original: sha256(original),
                notices: PageNotices::default()
            }
        );
        let unit = units
            .iter()
            .find(|unit| unit.state.scope == UnitScope::Page(page.id()))
            .unwrap();
        assert_eq!(unit.state.stage, StageKind::Ingest);
        assert_eq!(unit.state.status, UnitStatus::Current);
        assert_eq!(unit.outputs, [*page.source()]);
    }
}

/// Cada eje conserva su propia resolución hasta la base.
#[test]
fn the_declared_resolution_reaches_the_project_for_each_axis() {
    let plain = page(3);
    // 300 y 150 DPI en píxeles por metro, detrás de la firma y de IHDR.
    let [x, y] = [11_811_u32, 5_906];
    let mut declared = plain[..33].to_vec();
    let data = [&x.to_be_bytes()[..], &y.to_be_bytes(), &[1]].concat();
    chunk(&mut declared, b"pHYs", &data);
    declared.extend(&plain[33..]);
    let desk = Desk::new(&[("1.png", declared), ("2.png", plain)]);
    drop(desk.import().unwrap());
    let content = desk.open().load().unwrap().0;
    let [first, second] = [0, 1].map(|index| &content.pages[index].page);
    assert_eq!(first.resolution(), ResolutionOrigin::Declared);
    assert_eq!(second.resolution(), ResolutionOrigin::Assumed);
    // La página mide 30x20 píxeles.
    let size = |page: &Page| {
        let physical = page.dimensions().physical();
        [physical.width_pt(), physical.height_pt()]
    };
    for (found, expected) in [
        (size(first), [30.0 * 72.0 / 300.0, 20.0 * 72.0 / 150.0]),
        (size(second), [30.0 * 72.0 / 300.0, 20.0 * 72.0 / 300.0]),
    ] {
        for (found, expected) in found.into_iter().zip(expected) {
            assert!(
                (found - expected).abs() < 0.01,
                "{found} frente a {expected}"
            );
        }
    }
}

#[test]
fn a_damaged_page_does_not_stop_the_others_and_is_the_only_one_retried() {
    let desk = Desk::numbered(&[2]);
    let imported = desk.import().unwrap();
    assert_eq!(imported.outcome, ImportOutcome::Created);
    assert_eq!(failures(&imported), [(2, "2.png".to_owned(), DAMAGED)]);
    let slots = imported.project.import_slots().unwrap();
    let before = stored(&imported.project);
    let numbers: Vec<_> = before.iter().map(|page| (page.0, page.2)).collect();
    assert_eq!(numbers, [(1, 10), (3, 30), (4, 40)]);
    let status = |project: &Project| {
        let scope = UnitScope::Page(slots[1].page_id);
        let units = project.unit_states().unwrap();
        let unit = units.into_iter().find(|unit| unit.state.scope == scope);
        unit.map(|unit| unit.state.status)
    };
    assert_eq!(status(&imported.project), Some(UnitStatus::Failed));
    let revisions = imported.project.revisions().unwrap();
    drop(imported);

    // Con el mismo archivo falla otra vez y no cambia nada.
    let observed = Arc::new(Observed::new());
    let cancel = CancellationToken::new();
    let again = desk.import_with(&observed, 2, &cancel).unwrap();
    assert_eq!(again.outcome, ImportOutcome::Completed);
    assert_eq!(failures(&again), [(2, "2.png".to_owned(), DAMAGED)]);
    assert_eq!(observed.pages(), [2]);
    assert_eq!(again.project.revisions().unwrap(), revisions);
    assert_eq!(again.project.import_slots().unwrap(), slots);
    drop(again);

    // Corregido, incluso en otro formato, ocupa la plaza que tenía.
    fs::remove_file(desk.file(2)).unwrap();
    let fixed = gray(20, ImageFormat::Jpeg);
    fs::write(desk.request.input.join("2.jpg"), &fixed).unwrap();
    let observed = Arc::new(Observed::new());
    let completed = desk.import_with(&observed, 2, &cancel).unwrap();
    assert_eq!(completed.outcome, ImportOutcome::Completed);
    assert!(completed.failed.is_empty());
    assert_eq!(observed.pages(), [2]);
    let after = stored(&completed.project);
    assert_eq!(
        (after[1].0, after[1].1, after[1].2),
        (2, slots[1].page_id, 20)
    );
    assert_eq!([after[0], after[2], after[3]], before[..]);
    assert_eq!(status(&completed.project), Some(UnitStatus::Current));
    let slot = completed.project.import_slots().unwrap()[1];
    assert_eq!(
        slot.state,
        ImportState::Confirmed {
            original: sha256(&fixed),
            notices: PageNotices::default()
        }
    );
    let revisions = completed.project.revisions().unwrap();
    drop(completed);

    // Ya no queda nada: ni siquiera se decodifica.
    let observed = Arc::new(Observed::new());
    let resumed = desk.import_with(&observed, 2, &cancel).unwrap();
    assert_eq!(resumed.outcome, ImportOutcome::Resumed);
    assert!(observed.pages().is_empty());
    assert_eq!(resumed.project.revisions().unwrap(), revisions);
    drop(resumed);
    resume_project(&desk.request.project).unwrap();
}

#[test]
fn every_page_can_fail_for_its_own_reason() {
    let mut huge = b"\x89PNG\r\n\x1a\n".to_vec();
    let size = 60_000_u32.to_be_bytes();
    chunk(
        &mut huge,
        b"IHDR",
        &[&size[..], &size, &[8, 0, 0, 0, 0]].concat(),
    );
    chunk(&mut huge, b"IDAT", &[]);
    let whole = page(1);
    let gif = b"GIF89a\x01\0\x01\0\0\0\0;".to_vec();
    let desk = Desk::new(&[
        ("1.png", whole[..whole.len() - 20].to_vec()),
        ("2.png", huge),
        ("3.png", gif),
        ("4.png", Vec::new()),
    ]);
    let imported = desk.import().unwrap();
    assert_eq!(imported.outcome, ImportOutcome::Created);
    let expected = [
        DAMAGED,
        PageFailure::TooLarge,
        PageFailure::Unsupported(UnsupportedVariant::Format),
        DAMAGED,
    ];
    let found: Vec<_> = imported.failed.iter().map(|page| page.failure).collect();
    assert_eq!(found, expected);
    assert!(imported.project.load().unwrap().0.pages.is_empty());
    drop(imported);

    // El motivo sigue ahí al reabrir, sin ninguna página en el capítulo.
    let summary = desk.summary();
    assert_eq!(summary.pages.len(), 4);
    for (index, (page, failure)) in summary.pages.iter().zip(expected).enumerate() {
        assert_eq!(page.number as usize, index + 1);
        assert!(!page.imported);
        assert_eq!(page.import_failure, Some(failure));
        let stages =
            BTreeMap::from([(StageKind::Ingest, BTreeMap::from([(PlanState::Failed, 1)]))]);
        assert_eq!(page.overview.stages, stages);
    }
    assert!(summary.queue.is_empty());
    let slots = desk.slots();

    // Dos se corrigen; las otras siguen fallando.
    desk.write(1, &page(1));
    desk.write(3, &page(3));
    let imported = desk.import().unwrap();
    let numbers: Vec<_> = failures(&imported).iter().map(|page| page.0).collect();
    assert_eq!(numbers, [2, 4]);
    let ids: Vec<_> = stored(&imported.project)
        .iter()
        .map(|page| (page.0, page.1))
        .collect();
    assert_eq!(ids, [(1, slots[0].page_id), (3, slots[2].page_id)]);
    drop(imported);
    desk.write(2, &page(2));
    desk.write(4, &page(4));
    assert!(desk.import().unwrap().failed.is_empty());
    assert_eq!(desk.confirmed(), [1, 2, 3, 4]);
}

#[test]
fn a_chapter_with_missing_pages_is_shown_but_not_processed_or_exported() {
    let desk = Desk::numbered(&[2, 3]);
    drop(desk.import().unwrap());
    let before = desk.state();
    let expect = |error: PipelineError| {
        assert!(
            matches!(
                error,
                PipelineError::IncompleteImport {
                    missing: 2,
                    pages: 4
                }
            ),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "la importación no terminó: faltan 2 de 4 páginas"
        );
        assert_eq!(desk.state(), before);
    };
    expect(rejected(resume_project(&desk.request.project)));
    let mut project = desk.open();
    let output = desk.directory.path().join("cap01.pdf");
    let cancel = CancellationToken::new();
    expect(rejected(export_draft(&project, &output, &cancel, |_| {
        panic!("no se compone ninguna página")
    })));
    assert!(!desk.directory.path().join("cap01-BORRADOR.pdf").exists());
    let detect = TestDriver::new(StageKind::Detect, |_| noop());
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator.register_shared(detect.clone());
    for from in [None, Some(StageKind::Ingest), Some(StageKind::Detect)] {
        let options = RunOptions::default().between(from, None);
        expect(rejected(orchestrator.run_blocking(
            &mut project,
            &options,
            None,
        )));
    }
    assert_eq!(detect.calls(), 0);

    // El plan y el resumen sí se pueden pedir.
    let plan = orchestrator.plan(&project).unwrap();
    assert!(
        plan.iter()
            .all(|entry| entry.unit.key.stage != StageKind::Ingest)
    );
    let summary = desk.summary();
    let imported: Vec<_> = summary.pages.iter().map(|page| page.imported).collect();
    assert_eq!(imported, [true, false, false, true]);
    assert_eq!(
        summary.chapter.stages[&StageKind::Ingest],
        BTreeMap::from([(PlanState::Current, 2), (PlanState::Failed, 2)])
    );
    assert_eq!(
        summary.chapter.stages[&StageKind::Detect],
        BTreeMap::from([(PlanState::Pending, 2)])
    );
    assert!(summary.page(3).is_ok());
    assert!(matches!(
        rejected(summary.page(5)),
        PipelineError::UnknownPage { page: 5, pages: 4 }
    ));
}

#[test]
fn an_input_that_differs_from_what_was_confirmed_changes_nothing() {
    // La página 4 falta y su archivo ya está corregido: tampoco se importa.
    let desk = Desk::numbered(&[4]);
    drop(desk.import().unwrap());
    desk.write(4, &page(4));
    let before = desk.state();
    let mismatch = |expected: ProjectMismatch| {
        let observed = Arc::new(Observed::new());
        let error = rejected(desk.import_with(&observed, 2, &CancellationToken::new()));
        assert!(
            matches!(&error, PipelineError::Mismatch(found) if *found == expected),
            "{error}"
        );
        assert!(observed.pages().is_empty(), "se compara antes de importar");
        assert_eq!(desk.state(), before);
    };
    // Cambia la última confirmada.
    desk.write(3, &png(30, 20, 31));
    mismatch(changed(3));
    // Un archivo mayor que cualquier página importada no es la misma, y no
    // hace falta leerlo.
    let huge = fs::File::create(desk.file(3)).unwrap();
    huge.set_len(128 * 1024 * 1024 + 1).unwrap();
    drop(huge);
    mismatch(changed(3));
    desk.write(3, &page(3));
    // Sobra una.
    desk.write(5, &page(5));
    mismatch(ProjectMismatch::PageCount {
        project: 4,
        input: 5,
    });
    fs::remove_file(desk.file(5)).unwrap();
    // Falta una confirmada.
    fs::remove_file(desk.file(1)).unwrap();
    mismatch(ProjectMismatch::PageCount {
        project: 4,
        input: 3,
    });
    desk.write(1, &page(1));
    // Una etapa posterior a la detección tampoco, aunque solo falte una.
    let mut desk = desk;
    for from in [StageKind::BubbleSeg, StageKind::Typeset] {
        desk.request.from = Some(from);
        let error = rejected(desk.import());
        assert!(
            matches!(
                error,
                PipelineError::InvalidOptions(OptionsError::DetectionRequired { from: found })
                    if found == from
            ),
            "{error}"
        );
        assert_eq!(desk.state(), before);
    }
    desk.request.from = Some(StageKind::Ingest);
    assert!(desk.import().unwrap().failed.is_empty());
}

/// Al repetir se lee entero el archivo de una página grande, no solo su
/// principio.
#[test]
fn a_page_of_several_mebibytes_is_compared_whole() {
    let mut large = png(2_000, 2_500, 90);
    assert!(large.len() > 4 * 1024 * 1024);
    let desk = Desk::new(&[("1.png", large.clone()), ("2.png", page(2))]);
    assert!(desk.import().unwrap().failed.is_empty());
    let before = desk.state();
    assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Resumed);
    // Solo cambia el último byte.
    *large.last_mut().unwrap() ^= 1;
    desk.write(1, &large);
    let error = rejected(desk.import());
    assert!(
        matches!(&error, PipelineError::Mismatch(found) if *found == changed(1)),
        "{error}"
    );
    assert_eq!(desk.state(), before);
}

/// Los restos de una importación cortada solo se retiran cuando se va a
/// escribir.
#[test]
fn a_mismatch_does_not_even_remove_leftovers() {
    let desk = Desk::numbered(&[4]);
    let project = desk.import().unwrap().project;
    let slot = project.import_slots().unwrap()[3].page_id;
    project.assets().publish(slot, b"resto").unwrap();
    let leftover = asset_ref_path(
        &desk.request.project,
        &AssetRef {
            page_id: slot,
            role: AssetRole::SourceImage,
            fingerprint: sha256(b"resto"),
        },
    );
    drop(project);
    desk.write(4, &page(4));
    desk.write(1, &page(2));
    let error = rejected(desk.import());
    assert!(
        matches!(&error, PipelineError::Mismatch(found) if *found == changed(1)),
        "{error}"
    );
    assert!(leftover.is_file());
    desk.write(1, &page(1));
    assert!(desk.import().unwrap().failed.is_empty());
    assert!(!leftover.exists());
}

#[cfg(windows)]
#[test]
fn a_confirmed_page_that_cannot_be_read_is_not_called_different() {
    use std::os::windows::fs::OpenOptionsExt;
    let desk = Desk::numbered(&[4]);
    drop(desk.import().unwrap());
    let before = desk.state();
    // Otro programa la tiene abierta en exclusiva.
    let mut options = fs::OpenOptions::new();
    let busy = options.read(true).share_mode(0).open(desk.file(2)).unwrap();
    let error = rejected(desk.import());
    assert!(
        matches!(
            &error,
            PipelineError::Ingest(IngestFailure::Page {
                page,
                failure: PageFailure::Unreadable(_)
            }) if *page == input_page(2)
        ),
        "{error}"
    );
    // El nombre del archivo solo lo recibe quien lo pide.
    let shown = format!("{error} {error:?}");
    assert!(
        shown.contains("página 2") && !shown.contains("2.png"),
        "{shown}"
    );
    let PipelineError::Ingest(failure) = &error else {
        unreachable!()
    };
    let shown = format!("{failure} {failure:?}");
    assert!(!shown.contains("2.png"), "{shown}");
    assert_eq!(desk.state(), before);
    drop(busy);

    // Al importarla por primera vez, solo falla ella.
    let desk = Desk::numbered(&[]);
    let mut options = fs::OpenOptions::new();
    let busy = options.read(true).share_mode(0).open(desk.file(2)).unwrap();
    let imported = desk.import().unwrap();
    assert!(matches!(
        failures(&imported)[..],
        [(2, _, PageFailure::Unreadable(_))]
    ));
    drop((busy, imported));
    assert!(desk.import().unwrap().failed.is_empty());
}

#[test]
fn a_damaged_profile_is_announced_and_remembered() {
    let desk = Desk::numbered(&[4]);
    desk.write(2, &with_damaged_profile(&page(2)));
    let announced = |imported: &ImportedProject| -> Vec<(u32, String)> {
        let only = PageNotices {
            damaged_profile: true,
            ..PageNotices::default()
        };
        let pages = imported.noticed.iter();
        pages
            .map(|NoticedPage { page, notices }| {
                assert_eq!(*notices, only);
                (page.number, page.file.to_string_lossy().into_owned())
            })
            .collect()
    };
    let imported = desk.import().unwrap();
    assert_eq!(announced(&imported), [(2, "2.png".to_owned())]);
    // Es un aviso: la página se importa.
    assert_eq!(
        confirmed(&imported.project.import_slots().unwrap()),
        [1, 2, 3]
    );
    drop(imported);
    desk.write(4, &page(4));
    assert_eq!(
        announced(&desk.import().unwrap()),
        [(2, "2.png".to_owned())]
    );
    let summary = desk.summary();
    let damaged: Vec<_> = summary
        .pages
        .iter()
        .map(|page| page.notices.damaged_profile)
        .collect();
    assert_eq!(damaged, [false, true, false, false]);
}

// ---------------------------------------------------------------------------
// Cancelación, errores y pánicos

#[test]
fn cancelling_between_pages_keeps_what_was_confirmed() {
    let desk = Desk::numbered(&[]);
    let cancel = CancellationToken::new();
    let (token, root) = (cancel.clone(), desk.request.project.clone());
    let observed = Arc::new(Observed::before(move |index| {
        if index == 2 {
            wait_for_confirmed(&root, 2);
            token.cancel();
        }
    }));
    let stopped = rejected(desk.import_with(&observed, 1, &cancel));
    assert!(matches!(stopped, PipelineError::Cancelled));
    // Ni la que se estaba leyendo ni las siguientes.
    assert_eq!(observed.pages(), [1, 2, 3]);
    let slots = desk.slots();
    assert_eq!(confirmed(&slots), [1, 2]);
    assert_eq!(slots[2].state, ImportState::Pending);
    assert_eq!(slots[3].state, ImportState::Pending);
    let before = stored(&desk.open());
    let summary = desk.summary();
    assert_eq!(
        summary.chapter.stages[&StageKind::Ingest],
        BTreeMap::from([(PlanState::Pending, 2), (PlanState::Current, 2)])
    );

    let observed = Arc::new(Observed::new());
    let resumed = desk.import_with(&observed, 2, &CancellationToken::new());
    let resumed = resumed.unwrap();
    assert_eq!(resumed.outcome, ImportOutcome::Completed);
    assert_eq!(observed.pages(), [3, 4]);
    let after = stored(&resumed.project);
    assert_eq!(after[..2], before[..]);
    let ids: Vec<_> = after.iter().map(|page| page.1).collect();
    let reserved: Vec<_> = slots.iter().map(|slot| slot.page_id).collect();
    assert_eq!(ids, reserved);
}

/// El avance solo cuenta lo que ya está guardado, también una página que falla.
#[test]
fn the_progress_counts_the_pages_that_are_already_stored() {
    let desk = Desk::numbered(&[2]);
    let import = |check: &dyn Fn(usize)| {
        let mut seen = Vec::new();
        Orchestrator::new(PipelineConfig::default())
            .import_project_with_progress(
                &desk.request,
                &CancellationToken::new(),
                || {},
                |ImportProgress { settled, total }| {
                    assert_eq!(total, 4);
                    check(settled);
                    seen.push(settled);
                },
            )
            .unwrap();
        seen
    };
    let stored = |settled: usize| {
        let slots = desk.slots().into_iter();
        let stored = slots.filter(|slot| slot.state != ImportState::Pending);
        assert_eq!(stored.count(), settled);
    };
    assert_eq!(import(&stored), [0, 1, 2, 3, 4]);
    // La que falló se intenta otra vez: vuelve a faltar hasta que se guarda.
    desk.write(2, &page(2));
    let confirmed = |settled: usize| assert_eq!(desk.confirmed().len(), settled);
    assert_eq!(import(&confirmed), [3, 4]);
    // Sin nada que importar no hay avance.
    assert!(import(&confirmed).is_empty());
}

/// Sirve para saber si una carpeta vale antes de crear nada con ella.
#[test]
fn the_pages_of_an_input_are_counted_without_reading_them() {
    let desk = Desk::numbered(&[2]);
    let count = |input: &Path| {
        Orchestrator::new(PipelineConfig::default())
            .count_input_pages(input, &CancellationToken::new())
    };
    assert_eq!(count(&desk.request.input).unwrap(), 4);
    assert!(!desk.request.project.exists());
    let empty = tempfile::tempdir().unwrap();
    let error = rejected(count(empty.path()));
    assert!(matches!(
        error,
        PipelineError::Ingest(IngestFailure::NoPages)
    ));
}

#[test]
fn a_project_remembers_the_languages_needed_to_complete_it() {
    let mut desk = Desk::numbered(&[]);
    desk.request.source_language = SourceLanguage::English;
    desk.request.target_language = TargetLanguage::EuropeanSpanish;
    let project = desk.import().unwrap().project;
    let languages = project_languages(&project).unwrap();
    assert_eq!(
        languages,
        (SourceLanguage::English, TargetLanguage::EuropeanSpanish)
    );
}

#[test]
fn cancelling_during_the_last_page_does_not_confirm_it() {
    let desk = Desk::numbered(&[]);
    let cancel = CancellationToken::new();
    let (token, root) = (cancel.clone(), desk.request.project.clone());
    let observed = Arc::new(Observed::after(move |index| {
        if index == 3 {
            wait_for_confirmed(&root, 3);
            token.cancel();
        }
    }));
    let stopped = rejected(desk.import_with(&observed, 1, &cancel));
    assert!(matches!(stopped, PipelineError::Cancelled));
    assert_eq!(desk.confirmed(), [1, 2, 3]);
    // Tampoco se queda como fallida si además estaba dañada.
    desk.damage(4);
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let observed = Arc::new(Observed::after(move |_| token.cancel()));
    let stopped = rejected(desk.import_with(&observed, 1, &cancel));
    assert!(matches!(stopped, PipelineError::Cancelled));
    assert_eq!(desk.slots()[3].state, ImportState::Pending);
}

#[test]
fn cancelling_while_comparing_changes_nothing() {
    let desk = Desk::numbered(&[4]);
    drop(desk.import().unwrap());
    desk.write(4, &page(4));
    let before = desk.state();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let observed = Arc::new(Observed {
        enumerated: Box::new(move || token.cancel()),
        ..Observed::new()
    });
    let stopped = rejected(desk.import_with(&observed, 1, &cancel));
    assert!(matches!(stopped, PipelineError::Cancelled));
    assert_eq!(desk.state(), before);
}

/// Quien crea un proyecto no puede llenar con sus páginas el de otro programa
/// que se adelantó, aunque tenga las mismas páginas y los mismos idiomas.
#[test]
fn creating_never_touches_a_project_that_someone_else_made() {
    let desk = Desk::numbered(&[]);
    let theirs = desk.request.clone();
    // El otro reserva sus páginas y se detiene antes de confirmar ninguna.
    let interrupted =
        move || {
            let cancel = CancellationToken::new();
            let stopped = Orchestrator::new(PipelineConfig::default())
                .import_project_with_progress(&theirs, &cancel, || {}, |_| cancel.cancel());
            assert!(matches!(stopped, Err(PipelineError::Cancelled)));
        };
    let interrupted = Mutex::new(Some(interrupted));
    // Aparece después de comprobar que no había ninguno.
    let observed = Arc::new(Observed {
        enumerated: Box::new(move || {
            if let Some(interrupted) = interrupted.lock().unwrap().take() {
                interrupted();
            }
        }),
        ..Observed::new()
    });
    let create = |observed: &Arc<Observed>| {
        rejected(importer(observed, 1).create_project(
            &desk.request,
            &CancellationToken::new(),
            |_| panic!("no se creó"),
            |_| panic!("no se importa nada"),
        ))
    };
    assert!(matches!(create(&observed), PipelineError::ProjectExists));
    let before = desk.state();
    assert!(desk.confirmed().is_empty());
    // Tampoco si ya estaba.
    let error = create(&Arc::new(Observed::new()));
    assert!(matches!(error, PipelineError::ProjectExists));
    assert_eq!(desk.state(), before);
    assert!(observed.pages().is_empty());
}

/// Un pánico al decodificar no cuelga la importación, no la da por buena ni
/// pierde las demás páginas.
#[test]
fn a_panic_while_reading_only_fails_its_page() {
    for pages_in_flight in [1, 3] {
        let desk = Desk::numbered(&[]);
        let observed = Arc::new(Observed::before(|index| {
            assert!(index != 1 && index != 3, "pánico de prueba");
        }));
        let imported = desk
            .import_with(&observed, pages_in_flight, &CancellationToken::new())
            .unwrap();
        let panicked = PageFailure::Damaged(AdapterFailure::Runtime);
        assert_eq!(
            failures(&imported),
            [
                (2, "2.png".to_owned(), panicked),
                (4, "4.png".to_owned(), panicked)
            ]
        );
        assert_eq!(confirmed(&imported.project.import_slots().unwrap()), [1, 3]);
        drop(imported);
        assert!(desk.import().unwrap().failed.is_empty());
    }
}

#[test]
fn a_store_error_stops_the_import_and_keeps_what_was_confirmed() {
    let desk = Desk::numbered(&[]);
    let root = desk.request.project.clone();
    let blocked = Arc::new(Mutex::new(PathBuf::new()));
    let path = Arc::clone(&blocked);
    let observed = Arc::new(Observed::before(move |index| {
        if index == 1 {
            wait_for_confirmed(&root, 1);
            // Un archivo ocupa la carpeta de la página 2.
            let slots = open_project(&root).unwrap().import_slots().unwrap();
            let folder = root.join("pages").join(slots[1].page_id.to_string());
            fs::write(&folder, "").unwrap();
            *path.lock().unwrap() = folder;
        }
    }));
    let failed = rejected(desk.import_with(&observed, 1, &CancellationToken::new()));
    assert!(matches!(failed, PipelineError::Store(_)), "{failed}");
    assert_eq!(desk.confirmed(), [1]);
    assert_eq!(desk.slots()[1].state, ImportState::Pending);
    // El hilo que encontró el error no empieza otra página.
    assert_eq!(observed.pages(), [1, 2]);

    fs::remove_file(&*blocked.lock().unwrap()).unwrap();
    assert!(desk.import().unwrap().failed.is_empty());
}

// ---------------------------------------------------------------------------
// Concurrencia

#[test]
fn never_more_pages_are_read_at_once_than_the_limit() {
    let files: Vec<(String, Vec<u8>)> = (1..=9)
        .map(|number| (format!("{number}.png"), page(number)))
        .collect();
    let files: Vec<(&str, Vec<u8>)> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.clone()))
        .collect();
    for limit in [1, 3] {
        let desk = Desk::new(&files);
        let (active, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        // Las primeras se esperan: se leen de verdad a la vez.
        let together = Rendezvous::new(limit);
        let (running, most) = (Arc::clone(&active), Arc::clone(&peak));
        let observed = Arc::new(Observed {
            before: Box::new(move |_| {
                most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                assert!(together.arrive(WAIT));
            }),
            after: Box::new(move |_| {
                active.fetch_sub(1, Ordering::SeqCst);
            }),
            ..Observed::new()
        });
        let imported = desk
            .import_with(&observed, limit, &CancellationToken::new())
            .unwrap();
        assert_eq!(stored(&imported.project).len(), 9);
        assert_eq!(peak.load(Ordering::SeqCst), limit);
    }
}

#[test]
fn two_simultaneous_imports_create_one_project() {
    let desk = Desk::numbered(&[3]);
    // Las dos ven que no hay proyecto antes de que ninguna lo cree.
    let together = Rendezvous::new(2);
    let results: Vec<ImportedProject> = thread::scope(|scope| {
        let imports: Vec<_> = (0..2)
            .map(|_| {
                let together = Arc::clone(&together);
                let observed = Arc::new(Observed {
                    enumerated: Box::new(move || {
                        assert!(together.arrive(WAIT));
                    }),
                    ..Observed::new()
                });
                let desk = &desk;
                scope.spawn(move || desk.import_with(&observed, 2, &CancellationToken::new()))
            })
            .collect();
        imports
            .into_iter()
            .map(|import| import.join().unwrap().unwrap())
            .collect()
    });
    let created = results
        .iter()
        .filter(|imported| imported.outcome == ImportOutcome::Created);
    assert_eq!(created.count(), 1);
    for imported in &results {
        assert_eq!(failures(imported), [(3, "3.png".to_owned(), DAMAGED)]);
    }
    let pages = stored(&results[0].project);
    assert_eq!(stored(&results[1].project), pages);
    let numbers: Vec<_> = pages.iter().map(|page| page.0).collect();
    assert_eq!(numbers, [1, 2, 4]);
    drop(results);
    assert_eq!(desk.slots().len(), 4);
    let project = desk.open();
    let report = project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.problems.is_empty() && report.orphans.is_empty());
}

/// La que llega tarde no sigue con un proyecto que no es el que pidió.
#[test]
fn a_simultaneous_import_for_another_language_is_rejected() {
    let desk = Desk::numbered(&[]);
    let together = Rendezvous::new(2);
    let languages = [
        TargetLanguage::LatinAmericanSpanish,
        TargetLanguage::EuropeanSpanish,
    ];
    let results = thread::scope(|scope| {
        let imports = languages.map(|target_language| {
            let request = ImportRequest {
                target_language,
                ..desk.request.clone()
            };
            let together = Arc::clone(&together);
            scope.spawn(move || {
                let observed = Arc::new(Observed {
                    enumerated: Box::new(move || assert!(together.arrive(WAIT))),
                    ..Observed::new()
                });
                importer(&observed, 2).import_project(&request, &CancellationToken::new(), || {})
            })
        });
        imports.map(|import| import.join().unwrap())
    });
    let (created, late): (Vec<_>, Vec<_>) = languages
        .into_iter()
        .zip(results)
        .partition(|(_, result)| result.is_ok());
    let ([(language, Ok(created))], [(_, Err(late))]) = (&created[..], &late[..]) else {
        panic!("{created:?} {late:?}")
    };
    assert_eq!(created.outcome, ImportOutcome::Created);
    assert!(
        matches!(
            late,
            PipelineError::Mismatch(ProjectMismatch::TargetLanguage)
        ),
        "{late}"
    );
    assert_eq!(desk.summary().target_language, *language);
    assert_eq!(desk.confirmed(), [1, 2, 3, 4]);
}

/// Otra importación termina mientras esta tiene leída la primera página.
fn overtaken(
    desk: &Desk,
    change: impl Fn() + Send + Sync + 'static,
) -> Result<ImportedProject, PipelineError> {
    let request = desk.request.clone();
    let observed = Arc::new(Observed::after(move |index| {
        if index == 0 {
            change();
            let other = import_project(&request, &CancellationToken::new()).unwrap();
            assert!(other.failed.is_empty());
        }
    }));
    desk.import_with(&observed, 1, &CancellationToken::new())
}

#[test]
fn a_page_confirmed_by_another_import_is_never_replaced() {
    // Con los mismos archivos no se estorban.
    let desk = Desk::numbered(&[]);
    let imported = overtaken(&desk, || {}).unwrap();
    assert!(imported.failed.is_empty());
    assert_eq!(
        confirmed(&imported.project.import_slots().unwrap()),
        [1, 2, 3, 4]
    );

    // La otra confirmó un archivo distinto.
    let desk = Desk::numbered(&[]);
    let other = png(11, 20, 77);
    let (file, bytes) = (desk.file(1), other.clone());
    let error = rejected(overtaken(&desk, move || fs::write(&file, &bytes).unwrap()));
    assert!(
        matches!(
            error,
            PipelineError::Store(StoreError::PageAlreadyImported { number: 1 })
        ),
        "{error}"
    );
    let replaced = |slots: &[ImportSlot]| {
        assert_eq!(confirmed(slots), [1, 2, 3, 4]);
        let state = ImportState::Confirmed {
            original: sha256(&other),
            notices: PageNotices::default(),
        };
        assert_eq!(slots[0].state, state);
    };
    replaced(&desk.slots());
    // Repetir la petición compara y lo encuentra todo.
    assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Resumed);

    // Aquí estaba dañada y la otra leyó el archivo ya corregido: vale el suyo y
    // se sigue con las demás.
    let desk = Desk::numbered(&[1]);
    let (file, bytes) = (desk.file(1), other.clone());
    let imported = overtaken(&desk, move || fs::write(&file, &bytes).unwrap()).unwrap();
    assert!(imported.failed.is_empty());
    replaced(&imported.project.import_slots().unwrap());
}

// ---------------------------------------------------------------------------
// Proyectos anteriores

/// Deja la base como la versión 3, la última sin plazas. Al abrirla, el
/// almacén comprueba que sus tablas son exactamente las de esa versión.
fn downgrade(root: &Path) {
    let connection = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    remove_cleaning_doubt(&connection);
    let triggers: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'trigger' AND (name LIKE 'ingest_%' OR name IN ('pages_need_slot', 'pages_keep_slot', 'import_slots_immutable_delete'))")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for trigger in triggers {
        connection
            .execute_batch(&format!("DROP TRIGGER {trigger}"))
            .unwrap();
    }
    connection
        .execute_batch(
            "DROP TABLE import_slots;
             DELETE FROM work_unit_outputs WHERE stage = 'ingest';
             DELETE FROM work_units WHERE stage = 'ingest';",
        )
        .unwrap();
    remove_detections_role(&connection);
    connection
        .execute_batch("ALTER TABLE regions DROP COLUMN dismissed;")
        .unwrap();
    connection.pragma_update(None, "user_version", 3).unwrap();
}

/// Devuelve `work_units` a su forma anterior a la versión 7, con sus filas y sus
/// disparadores. Los `CHECK` del resultado solo se cambian creando otra tabla.
fn remove_cleaning_doubt(connection: &rusqlite::Connection) {
    let triggers = ["insert", "update", "delete"].map(|kind| -> String {
        connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = ?1",
                [format!("ingest_units_{kind}")],
                |row| row.get(0),
            )
            .unwrap()
    });
    connection
        .execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             CREATE TEMP TABLE saved AS SELECT * FROM work_units;
             DROP TABLE work_units;
             {WORK_UNITS_V6}
             INSERT INTO work_units
             SELECT stage, scope, status, input_key, revision,
                    result_kind, result_max_chars, result_digest FROM saved;
             DROP TABLE saved;
             {};
             PRAGMA foreign_keys = ON;",
            triggers.join(";\n")
        ))
        .unwrap();
}

const WORK_UNITS_V6: &str = "CREATE TABLE work_units (
    stage TEXT NOT NULL CHECK (stage IN (
        'ingest', 'detect', 'bubble_seg', 'panels_order', 'classify', 'ocr', 'bible',
        'effective_classification', 'clean', 'budget', 'translate', 'resolve_notes',
        'sfx_anchor', 'typeset', 'export')),
    scope TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('pending', 'current', 'stale', 'failed', 'skipped', 'uncertain')),
    input_key BLOB CHECK (input_key IS NULL OR length(input_key) = 32),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    PRIMARY KEY (stage, scope)
) STRICT, WITHOUT ROWID;
ALTER TABLE work_units ADD COLUMN result_kind TEXT NOT NULL DEFAULT 'none'
    CHECK (result_kind IN ('none', 'max_chars', 'digest'));
ALTER TABLE work_units ADD COLUMN result_max_chars INTEGER
    CHECK (result_max_chars IS NULL
           OR (result_kind = 'max_chars' AND result_max_chars BETWEEN 1 AND 4294967295));
ALTER TABLE work_units ADD COLUMN result_digest BLOB
    CHECK ((result_kind = 'digest') = (result_digest IS NOT NULL)
           AND (result_digest IS NULL OR length(result_digest) = 32));";

/// Quita de `work_unit_outputs` el rol que añadió la versión 6. SQLite no deja
/// cambiar un `CHECK`: hay que crear la tabla de nuevo.
fn remove_detections_role(connection: &rusqlite::Connection) {
    let table: String = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name = 'work_unit_outputs'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let old = table
        .replace("\"work_unit_outputs\"", "work_unit_outputs")
        .replace(",\n        'detections'", "");
    assert!(!old.contains("detections"), "{old}");
    connection
        .execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             CREATE TEMP TABLE saved AS SELECT * FROM work_unit_outputs;
             DROP TABLE work_unit_outputs;
             {old};
             INSERT INTO work_unit_outputs SELECT * FROM saved;
             DROP TABLE saved;
             PRAGMA foreign_keys = ON;"
        ))
        .unwrap();
}

/// Proyecto como los de S1.6: cada recurso de origen es el propio archivo PNG.
fn migrated(desk: &Desk, pages: &[u32]) {
    let imported = desk.import().unwrap().project;
    let chapter = imported.chapter().unwrap();
    let series = imported.applied_series().unwrap();
    let dimensions = imported.load().unwrap().0.pages[0].page.dimensions();
    drop(imported);
    let old = desk.directory.path().join("antiguo.musubi");
    let mut project = Project::create(&old, &chapter, &series).unwrap();
    let mut ids = SystemIdGenerator::new().unwrap();
    let sources: Vec<_> = pages
        .iter()
        .map(|number| {
            let id = PageId::generate(&mut ids);
            let bytes = fs::read(desk.file(*number)).unwrap();
            let source = project.assets().publish(id, &bytes).unwrap();
            let asset = AssetRef {
                page_id: id,
                role: AssetRole::SourceImage,
                fingerprint: source.fingerprint(),
            };
            let number = NonZeroU32::new(*number).unwrap();
            let resolution = ResolutionOrigin::Assumed;
            let page = Page::new(id, chapter.id, number, dimensions, resolution, asset);
            (source, page)
        })
        .collect();
    let precondition = project.revisions().unwrap().expect_all_pipeline();
    project
        .commit(precondition, &command("pipeline.import"), |writer| {
            for (source, page) in sources {
                writer.confirm_asset(&source)?;
                writer.insert_page_content(&PageContent {
                    page,
                    panels: Vec::new(),
                    regions: Vec::new(),
                })?;
            }
            Ok(())
        })
        .unwrap();
    drop(project);
    downgrade(&old);
}

#[test]
fn a_project_from_before_the_slots_is_resumed() {
    let mut desk = Desk::numbered(&[]);
    migrated(&desk, &[1, 2, 3, 4]);
    desk.request.project = desk.directory.path().join("antiguo.musubi");
    let observed = Arc::new(Observed::new());
    let imported = desk
        .import_with(&observed, 2, &CancellationToken::new())
        .unwrap();
    assert_eq!(imported.outcome, ImportOutcome::Resumed);
    assert!(imported.failed.is_empty() && observed.pages().is_empty());
    drop(imported);
    resume_project(&desk.request.project).unwrap();
    let summary = desk.summary();
    assert_eq!(
        summary.chapter.stages[&StageKind::Ingest],
        BTreeMap::from([(PlanState::Current, 4)])
    );

    let before = desk.state();
    desk.write(2, &png(20, 20, 21));
    let error = rejected(desk.import());
    let PipelineError::Mismatch(mismatch) = error else {
        panic!("{error}")
    };
    assert_eq!(mismatch, changed(2));
    let shown = format!("{mismatch} {mismatch:?}");
    assert!(
        shown.contains("página 2") && !shown.contains("2.png"),
        "{shown}"
    );
    assert_eq!(desk.state(), before);

    // Uno que se cortó antes de tener páginas se completa.
    let mut desk = Desk::numbered(&[]);
    migrated(&desk, &[]);
    desk.request.project = desk.directory.path().join("antiguo.musubi");
    let empty = rejected(resume_project(&desk.request.project));
    assert!(matches!(empty, PipelineError::NoPages));
    assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Completed);
    assert_eq!(desk.confirmed(), [1, 2, 3, 4]);
}

/// Falta el recurso de una página ya importada: se dice, y no se confunde con
/// una importación pendiente.
#[test]
fn a_lost_source_image_is_shown_in_its_ingest_unit() {
    let desk = Desk::numbered(&[]);
    let project = desk.import().unwrap().project;
    let source = *project.load().unwrap().0.pages[1].page.source();
    let path = asset_ref_path(&desk.request.project, &source);
    make_writable(&path);
    fs::remove_file(&path).unwrap();
    drop(project);
    let summary = desk.summary();
    let page = summary.page(2).unwrap();
    assert!(page.imported);
    assert_eq!(
        page.overview.stages[&StageKind::Ingest],
        BTreeMap::from([(PlanState::MissingOutputs, 1)])
    );
}
