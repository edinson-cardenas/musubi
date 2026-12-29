//! Importación de un PDF con un adaptador sintético: huella del documento,
//! copias, avisos y fallos (S2.2; §6.3).

mod support;

use std::fs;

use musubi_domain::stages::ingest::{
    IngestError, PageFailure, PageNotices, PdfFailure, UnsupportedVariant,
};
use musubi_pipeline::{
    ImportSlot, ImportState, ImportedProject, InputPage, NoticedPage, ProjectMismatch, open_project,
};
use support::pdf::{FakePdf, Sheet};
use support::*;

const DAMAGED: PageFailure = PageFailure::Damaged(AdapterFailure::InvalidData);
const FILE: &str = "capítulo-centinela.pdf";

/// Un PDF y el proyecto que sale de él.
struct Desk {
    directory: tempfile::TempDir,
    pdf: FakePdf,
}

impl Desk {
    fn new() -> Self {
        Self {
            directory: tempfile::tempdir().unwrap(),
            pdf: FakePdf::default(),
        }
    }

    /// Un proyecto con las cuatro páginas del documento `original`.
    fn imported() -> Self {
        let desk = Self::new();
        desk.save("original", sheets());
        assert!(desk.import().unwrap().failed.is_empty());
        desk.pdf.take_loaded();
        desk
    }

    fn save(&self, mark: &str, sheets: Vec<Sheet>) -> Fingerprint {
        self.pdf.save(&self.input(), mark, Ok(sheets))
    }

    fn input(&self) -> PathBuf {
        self.directory.path().join(FILE)
    }

    fn project(&self) -> PathBuf {
        self.directory.path().join("cap01.musubi")
    }

    fn import(&self) -> Result<ImportedProject, PipelineError> {
        self.import_with(&CancellationToken::new())
    }

    fn import_with(&self, cancel: &CancellationToken) -> Result<ImportedProject, PipelineError> {
        let limits = ConcurrencyLimits::new(1, 1).unwrap();
        let mut orchestrator = Orchestrator::new(PipelineConfig::new(limits));
        orchestrator.register_ingestor(Arc::new(self.pdf.clone()));
        let request = ImportRequest {
            project: self.project(),
            input: self.input(),
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        orchestrator.import_project(&request, cancel, || {})
    }

    fn slots(&self) -> Vec<ImportSlot> {
        open_project(&self.project())
            .unwrap()
            .import_slots()
            .unwrap()
    }

    /// Huella guardada de cada página confirmada.
    fn originals(&self) -> Vec<Option<Fingerprint>> {
        let slots = self.slots().into_iter();
        slots
            .map(|slot| match slot.state {
                ImportState::Confirmed { original, .. } => Some(original),
                _ => None,
            })
            .collect()
    }

    /// Lo que no puede cambiar si una petición se rechaza.
    fn state(&self) -> (Revisions, Vec<ImportSlot>, ChapterContent) {
        let project = open_project(&self.project()).unwrap();
        (
            project.revisions().unwrap(),
            project.import_slots().unwrap(),
            project.load().unwrap().0,
        )
    }

    /// La petición se rechaza sin cambiar nada.
    fn rejected(&self) -> PipelineError {
        let before = self.state();
        let error = error(self.import());
        assert_eq!(self.state(), before);
        error
    }
}

fn error(result: Result<ImportedProject, PipelineError>) -> PipelineError {
    match result {
        Ok(_) => panic!("se esperaba un error"),
        Err(error) => error,
    }
}

fn sheets() -> Vec<Sheet> {
    (1..=4).map(Sheet::numbered).collect()
}

fn page(number: u32) -> InputPage {
    InputPage {
        number,
        file: FILE.into(),
        in_pdf: true,
    }
}

fn assert_changed(error: &PipelineError, number: u32) {
    assert!(
        matches!(
            error,
            PipelineError::Mismatch(ProjectMismatch::Page { page: found })
                if *found == page(number)
        ),
        "{error}"
    );
}

#[test]
fn a_file_is_imported_as_a_pdf_and_resumed_without_reading_its_pages() {
    let desk = Desk::new();
    let original = desk.save("original", sheets());
    let imported = desk.import().unwrap();
    assert_eq!(imported.outcome, ImportOutcome::Created);
    assert!(imported.failed.is_empty() && imported.noticed.is_empty());
    let content = imported.project.load().unwrap().0;
    let found: Vec<_> = content
        .pages
        .iter()
        .map(|page| {
            let page = &page.page;
            assert_eq!(page.resolution(), ResolutionOrigin::Declared);
            (page.number().get(), page.dimensions().work().width())
        })
        .collect();
    assert_eq!(found, [(1, 10), (2, 20), (3, 30), (4, 40)]);
    drop(imported);
    assert_eq!(desk.originals(), [Some(original); 4]);
    assert_eq!(desk.pdf.take_loaded(), [1, 2, 3, 4]);

    assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Resumed);
    assert_eq!(desk.pdf.take_loaded(), [0; 0]);
}

/// Cada plaza conserva la huella de la copia de la que salió, y se compara con
/// ella y no con la de las demás.
#[test]
fn a_repaired_copy_only_imports_the_missing_page() {
    let desk = Desk::new();
    let mut damaged = sheets();
    damaged[1] = damaged[1].failing(DAMAGED);
    let original = desk.save("original", damaged);
    let imported = desk.import().unwrap();
    assert_eq!(imported.failed.len(), 1);
    assert_eq!(imported.failed[0].page, page(2));
    assert_eq!(imported.failed[0].failure, DAMAGED);
    drop(imported);
    desk.pdf.take_loaded();

    // El mismo documento: solo se vuelve a leer la que falta.
    let again = desk.import().unwrap();
    assert_eq!(again.outcome, ImportOutcome::Completed);
    assert_eq!(again.failed.len(), 1);
    drop(again);
    assert_eq!(desk.pdf.take_loaded(), [2]);

    let repaired = desk.save("reparado", sheets());
    let completed = desk.import().unwrap();
    assert_eq!(completed.outcome, ImportOutcome::Completed);
    assert!(completed.failed.is_empty());
    drop(completed);
    assert_eq!(desk.pdf.take_loaded(), [1, 2, 3, 4]);
    let mixed = [original, repaired, original, original].map(Some);
    assert_eq!(desk.originals(), mixed);

    // Con la misma copia solo se leen las que salieron de la otra.
    assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Resumed);
    assert_eq!(desk.pdf.take_loaded(), [1, 3, 4]);
    // Una tercera se compara entera y no cambia las huellas.
    desk.save("tercera", sheets());
    assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Resumed);
    assert_eq!(desk.pdf.take_loaded(), [1, 2, 3, 4]);
    assert_eq!(desk.originals(), mixed);
}

#[test]
fn a_copy_with_a_different_page_is_rejected() {
    let changes: [fn(&mut Sheet); 5] = [
        |sheet| sheet.tone += 1,
        |sheet| sheet.color = true,
        |sheet| sheet.width += 1,
        // Algo más de lo que puede deberse a un redondeo.
        |sheet| sheet.width_pt += points(0.051),
        |sheet| sheet.height_pt -= points(0.051),
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let desk = Desk::imported();
        let mut copy = sheets();
        change(&mut copy[2]);
        desk.save("copia", copy);
        println!("cambio {index}");
        assert_changed(&desk.rejected(), 3);
        // Las siguientes ya no se leen.
        assert_eq!(desk.pdf.take_loaded(), [1, 2, 3]);
    }

    // También si faltaba otra página, que no llega a importarse.
    let desk = Desk::new();
    let mut damaged = sheets();
    damaged[0] = damaged[0].failing(DAMAGED);
    desk.save("original", damaged);
    drop(desk.import().unwrap());
    let mut copy = sheets();
    copy[3].tone += 1;
    desk.save("copia", copy);
    assert_changed(&desk.rejected(), 4);

    let desk = Desk::imported();
    desk.save("copia", sheets()[..3].to_vec());
    let error = desk.rejected();
    assert!(
        matches!(
            error,
            PipelineError::Mismatch(ProjectMismatch::PageCount {
                project: 4,
                input: 3
            })
        ),
        "{error}"
    );
    assert_eq!(desk.pdf.take_loaded(), [0; 0]);
}

fn points(millimetres: f32) -> f32 {
    millimetres * 72.0 / 25.4
}

/// Algunos programas redondean las medidas al guardar: hasta 0,05 mm por lado
/// es la misma página, y se conserva el tamaño que ya tenía.
#[test]
fn a_copy_with_rounded_sizes_is_the_same() {
    for (width, height) in [(0.049, 0.049), (-0.049, 0.049), (0.0, -0.049)] {
        let desk = Desk::imported();
        let before = desk.state();
        let mut copy = sheets();
        for sheet in &mut copy {
            sheet.width_pt += points(width);
            sheet.height_pt += points(height);
        }
        desk.save("redondeada", copy);
        assert_eq!(desk.import().unwrap().outcome, ImportOutcome::Resumed);
        assert_eq!(desk.pdf.take_loaded(), [1, 2, 3, 4]);
        assert_eq!(desk.state(), before);
    }
}

#[test]
fn notices_are_announced_and_a_copy_does_not_change_them() {
    let desk = Desk::new();
    let reduced_dpi = NonZeroU32::new(212);
    let mut original = sheets();
    original[1].reduced_dpi = reduced_dpi;
    original[2].annotations = true;
    desk.save("original", original);
    let none = PageNotices::default();
    let expected = [
        NoticedPage {
            page: page(2),
            notices: PageNotices {
                reduced_dpi,
                ..none
            },
        },
        NoticedPage {
            page: page(3),
            notices: PageNotices {
                annotations: true,
                ..none
            },
        },
    ];
    assert_eq!(desk.import().unwrap().noticed, expected);
    let summary = Orchestrator::new(PipelineConfig::default())
        .summary(
            &open_project(&desk.project()).unwrap(),
            musubi_store::CheckDepth::Full,
        )
        .unwrap();
    let shown: Vec<_> = summary.pages.iter().map(|page| page.notices).collect();
    let [reduced, annotated] = expected.each_ref().map(|noticed| noticed.notices);
    assert_eq!(shown, [none, reduced, annotated, none]);

    // Los mismos dibujos, con las anotaciones en otra página.
    let mut copy = sheets();
    copy[0].annotations = true;
    desk.save("copia", copy);
    let resumed = desk.import().unwrap();
    assert_eq!(resumed.outcome, ImportOutcome::Resumed);
    assert_eq!(resumed.noticed, expected);
}

/// No se sabe si es la misma: ni se acepta ni se la llama distinta.
#[test]
fn a_confirmed_page_that_the_copy_cannot_show_is_not_called_different() {
    for (failure, reason) in [
        (Some(DAMAGED), "está dañada o no se puede interpretar"),
        (
            Some(PageFailure::TooLarge),
            "la página o una de sus imágenes es demasiado grande",
        ),
        (
            Some(PageFailure::Unreadable(AdapterFailure::Io)),
            "no se pudo leer del PDF",
        ),
        (
            Some(PageFailure::Unsupported(UnsupportedVariant::Format)),
            "una de sus imágenes usa un formato no admitido",
        ),
        // Un pánico del adaptador.
        (None, "está dañada o no se puede interpretar"),
    ] {
        let desk = Desk::imported();
        let mut copy = sheets();
        if let Some(failure) = failure {
            copy[1] = copy[1].failing(failure);
        } else {
            desk.pdf.before(|index| assert_ne!(index, 1, "de prueba"));
        }
        desk.save("copia", copy);
        let error = desk.rejected();
        let panicked = PageFailure::Damaged(AdapterFailure::Runtime);
        let PipelineError::Ingest(IngestFailure::Page {
            page: found,
            failure: cause,
        }) = &error
        else {
            panic!("{error}")
        };
        assert_eq!((found, *cause), (&page(2), failure.unwrap_or(panicked)));
        assert_eq!(
            error.to_string(),
            format!(
                "no se pudieron importar las páginas: no se pudo comprobar la página 2 de la \
                 entrada: {reason}"
            )
        );
        assert!(!format!("{found:?}").contains("centinela"));
    }
}

#[test]
fn cancelling_the_comparison_changes_nothing() {
    let desk = Desk::imported();
    let mut copy = sheets();
    // Lo que se leyó tras cancelar no dice nada de la copia.
    copy[1].tone += 1;
    desk.save("copia", copy);
    let before = desk.state();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    desk.pdf.before(move |index| {
        if index == 1 {
            token.cancel();
        }
    });
    let stopped = error(desk.import_with(&cancel));
    assert!(matches!(stopped, PipelineError::Cancelled), "{stopped}");
    assert_eq!(desk.pdf.take_loaded(), [1, 2]);
    assert_eq!(desk.state(), before);
}

/// Se desconecta el disco del PDF: no es culpa de ninguna página.
#[test]
fn a_source_that_stops_being_readable_stops_the_import_and_is_resumed() {
    let desk = Desk::new();
    let mut disconnected = sheets();
    disconnected[2].unreadable_source = true;
    let original = desk.save("original", disconnected);
    let stopped = error(desk.import());
    assert!(
        matches!(stopped, PipelineError::Ingest(IngestFailure::ReadInput)),
        "{stopped}"
    );
    assert_eq!(desk.pdf.take_loaded(), [1, 2, 3]);
    let before = desk.slots();
    let states: Vec<_> = before.iter().map(|slot| slot.state).collect();
    assert!(states[..2].iter().all(|state| state.is_confirmed()));
    assert_eq!(states[2..], [ImportState::Pending; 2]);

    // El mismo archivo, que se vuelve a leer.
    desk.save("original", sheets());
    let resumed = desk.import().unwrap();
    assert_eq!(resumed.outcome, ImportOutcome::Completed);
    assert!(resumed.failed.is_empty());
    assert_eq!(desk.pdf.take_loaded(), [3, 4]);
    assert_eq!(desk.slots()[..2], before[..2]);
    assert_eq!(desk.originals(), [Some(original); 4]);
}

/// Un recurso dañado es un problema del proyecto, no de la copia.
#[test]
fn a_damaged_project_is_not_blamed_on_the_copy() {
    let desk = Desk::imported();
    desk.save("copia", sheets());
    let content = open_project(&desk.project()).unwrap().load().unwrap().0;
    let path = asset_ref_path(&desk.project(), content.pages[0].page.source());
    make_writable(&path);
    fs::write(&path, "roto").unwrap();
    let error = error(desk.import());
    assert!(matches!(error, PipelineError::Store(_)), "{error}");
}

#[test]
fn a_pdf_that_cannot_be_opened_creates_nothing() {
    let failures = [
        PdfFailure::LibraryMissing,
        PdfFailure::LibraryInvalid,
        PdfFailure::UnsupportedPlatform,
        PdfFailure::NotPdf,
        PdfFailure::Encrypted,
        PdfFailure::Damaged,
        PdfFailure::TooLarge,
    ];
    let desk = Desk::new();
    let files = || fs::read_dir(desk.directory.path()).unwrap().count();
    for failure in failures {
        let pages = Err(IngestError::Pdf(failure));
        desk.pdf.save(&desk.input(), "inútil", pages);
        let error = error(desk.import());
        assert!(
            matches!(&error, PipelineError::Ingest(IngestFailure::Pdf(found)) if *found == failure),
            "{error}"
        );
        assert!(error.to_string().ends_with(&failure.to_string()), "{error}");
        assert_eq!(files(), 1);
    }

    // El adaptador consulta la cancelación mientras abre el documento.
    desk.save("original", sheets());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = error(desk.import_with(&cancel));
    assert!(matches!(stopped, PipelineError::Cancelled), "{stopped}");
    assert_eq!(files(), 1);
}
