//! Lectura, publicación y confirmación de cada página de la entrada (§6.3).
//!
//! Los hilos de trabajo leen, normalizan, codifican y publican una página cada
//! uno, y solo devuelven sus datos: nunca hay más imágenes en memoria que
//! hilos. El hilo que abrió el proyecto confirma cada página en su propia
//! transacción.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::vec;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestRequest, IngestedPage, Ingestor, PageFailure, ProfileOutcome, SourceLocator,
    SourcePage,
};
use musubi_domain::{AssetRef, AssetRole, ChapterId, Fingerprint, Page, PageDimensions};
use musubi_ingest::{MAX_FILE_BYTES, encode_png};
use musubi_store::{
    AssetPublisher, CommandKind, ErrorOrigin, ImportSlot, ImportState, Precondition, Project,
    PublishedAsset, StoreError, sha256_reader,
};

use super::{InputPage, check_cancelled};
use crate::cancel::CancellationToken;
use crate::config::ConcurrencyLimits;
use crate::error::{IngestFailure, PipelineError, ProjectMismatch};

/// Plaza del proyecto y página de la entrada que le corresponde.
pub(super) type Entry = (ImportSlot, SourcePage);

/// Página publicada, todavía sin ninguna referencia en la base.
struct Prepared {
    asset: PublishedAsset,
    page: Page,
    original: Fingerprint,
    profile: ProfileOutcome,
}

/// Lo que devuelve un hilo de una página. El error exterior detiene la
/// importación; el interior solo afecta a la página.
type Outcome = Result<Result<Prepared, PageFailure>, PipelineError>;

/// Condición de las escrituras de la importación: no leen ningún alcance.
pub(super) fn import_guard() -> Precondition {
    Precondition::Pipeline(BTreeMap::new())
}

/// Comprueba que los archivos de las páginas confirmadas siguen siendo los que
/// se importaron. No hace falta decodificarlos ni retenerlos en memoria.
pub(super) fn check_confirmed(
    entries: &[Entry],
    input: &Path,
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    for (slot, source) in entries {
        let ImportState::Confirmed { original, .. } = slot.state else {
            continue;
        };
        let found = match &source.locator {
            SourceLocator::File(path) => fingerprint(path, MAX_FILE_BYTES, cancel),
            // Ningún adaptador enumera todavía páginas PDF (S2.2).
            SourceLocator::PdfPage(_) => Err(ErrorKind::Unsupported.into()),
        };
        // Cancelar corta la lectura: su error no dice nada del archivo.
        check_cancelled(cancel)?;
        let page = || InputPage::new(slot, source, input);
        let found = found.map_err(|error| IngestFailure::Page {
            page: page(),
            failure: PageFailure::Unreadable(error.into()),
        })?;
        if found != Some(original) {
            return Err(ProjectMismatch::Page { page: page() }.into());
        }
    }
    Ok(())
}

/// Huella de un archivo, o `None` si ocupa más de `limit` bytes: no puede ser
/// el de una página importada. Cancelar interrumpe la lectura con un error.
fn fingerprint(
    path: &Path,
    limit: u64,
    cancel: &CancellationToken,
) -> io::Result<Option<Fingerprint>> {
    // Antes de abrirlo: abrir otra cosa que un archivo podría no terminar.
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    if metadata.len() > limit {
        return Ok(None);
    }
    // El archivo puede crecer después de consultar su tamaño.
    let reader = File::open(path)?.take(limit + 1);
    let (fingerprint, read) = sha256_reader(Cancellable { reader, cancel })?;
    Ok((read <= limit).then_some(fingerprint))
}

/// Lector que falla en cuanto se cancela.
struct Cancellable<'a, R> {
    reader: R,
    cancel: &'a CancellationToken,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(ErrorKind::Other.into());
        }
        self.reader.read(buffer)
    }
}

/// Importa las páginas de `entries` y deja cada una confirmada o fallida. Un
/// error del almacén o la cancelación detienen las que faltan y conservan lo
/// confirmado.
pub(super) fn import_pages(
    project: &mut Project,
    ingestor: &dyn Ingestor,
    request: &IngestRequest,
    entries: Vec<Entry>,
    limits: ConcurrencyLimits,
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    let publisher = project.publisher()?;
    let importer = Importer {
        ingestor,
        request,
        publisher: &publisher,
        chapter: project.chapter()?.id,
        cancel,
    };
    let command = CommandKind::new("pipeline.import")?;
    let workers = worker_count(limits, entries.len());
    let queue = Mutex::new(entries.into_iter());
    thread::scope(|scope| {
        let (sender, results) = mpsc::channel();
        for _ in 0..workers {
            let (sender, importer, queue) = (sender.clone(), &importer, &queue);
            scope.spawn(move || importer.work(queue, &sender));
        }
        // El canal se cierra cuando termina el último hilo. Al salir con un
        // error se cierra antes, y cada hilo termina tras su página.
        drop(sender);
        for (slot, outcome) in results {
            record(project, &command, &slot, &outcome?, cancel)?;
        }
        Ok(())
    })
}

/// Cada hilo tiene una página en memoria y ocupa una tarea de CPU.
fn worker_count(limits: ConcurrencyLimits, pages: usize) -> usize {
    let limit = limits.pages_in_flight().min(limits.cpu_tasks());
    limit.get().min(pages)
}

/// Lo que comparten los hilos de trabajo.
struct Importer<'a> {
    ingestor: &'a dyn Ingestor,
    request: &'a IngestRequest,
    publisher: &'a AssetPublisher,
    chapter: ChapterId,
    cancel: &'a CancellationToken,
}

impl Importer<'_> {
    /// Prepara páginas hasta que no quedan, se cancela, un error detiene la
    /// importación o nadie espera más resultados.
    fn work(&self, queue: &Mutex<vec::IntoIter<Entry>>, results: &Sender<(ImportSlot, Outcome)>) {
        while !self.cancel.is_cancelled() {
            let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((slot, source)) = next else {
                return;
            };
            // Un pánico que no es de la decodificación es un error de Musubi:
            // se detiene la importación, sin perder lo confirmado.
            let outcome = catch_unwind(AssertUnwindSafe(|| self.prepare(&slot, &source)))
                .unwrap_or(Err(PipelineError::BackgroundTask));
            let stop = outcome.is_err();
            if results.send((slot, outcome)).is_err() || stop {
                return;
            }
        }
    }

    fn prepare(&self, slot: &ImportSlot, source: &SourcePage) -> Outcome {
        let _span = tracing::debug_span!(
            "pipeline.import.load",
            chapter = %self.chapter,
            page = %slot.page_id,
            number = slot.number
        )
        .entered();
        let IngestedPage {
            image,
            physical,
            resolution,
            source_fingerprint: original,
            profile,
            pdf_extraction: _,
        } = match decoding(|| self.ingestor.load(self.request, source)) {
            Ok(Ok(page)) => page,
            Ok(Err(IngestError::Page { failure, .. })) | Err(failure) => return Ok(Err(failure)),
            Ok(Err(error)) => return Err(IngestFailure::from(error).into()),
        };
        check_cancelled(self.cancel)?;
        let dimensions = PageDimensions::new(image.as_image().size(), physical);
        let encoded = match decoding(|| encode_png(&image)) {
            Ok(Ok(encoded)) => encoded,
            Ok(Err(cause)) => return Ok(Err(PageFailure::Damaged(cause))),
            Err(failure) => return Ok(Err(failure)),
        };
        // Escribir en el disco puede tardar y ya no la necesita.
        drop(image);
        check_cancelled(self.cancel)?;
        let asset = self.publisher.publish(slot.page_id, &encoded)?;
        let page = Page::new(
            slot.page_id,
            self.chapter,
            slot.number,
            dimensions,
            resolution,
            AssetRef {
                page_id: slot.page_id,
                role: AssetRole::SourceImage,
                fingerprint: asset.fingerprint(),
            },
        );
        Ok(Ok(Prepared {
            asset,
            page,
            original,
            profile,
        }))
    }
}

/// Un pánico al decodificar o codificar una imagen cuenta como un fallo de esa
/// página: las demás siguen.
fn decoding<T>(step: impl FnOnce() -> T) -> Result<T, PageFailure> {
    catch_unwind(AssertUnwindSafe(step)).map_err(|_| PageFailure::Damaged(AdapterFailure::Runtime))
}

/// Confirma una página o su fallo en una transacción.
fn record(
    project: &mut Project,
    command: &CommandKind,
    slot: &ImportSlot,
    prepared: &Result<Prepared, PageFailure>,
    cancel: &CancellationToken,
) -> Result<(), PipelineError> {
    let _span = tracing::debug_span!(
        "pipeline.import.page",
        page = %slot.page_id,
        number = slot.number
    )
    .entered();
    if let Err(failure) = prepared {
        // La CLI ya muestra cada fallo con su archivo.
        tracing::info!(cause = %failure, "no se pudo importar una página");
    }
    let committed = project.commit(import_guard(), command, |writer| {
        // Con el bloqueo de escritura ya tomado: un resultado que llega
        // después de cancelar no se confirma.
        if cancel.is_cancelled() {
            return Err(StoreError::Abandoned);
        }
        match prepared {
            Ok(ready) => {
                writer.confirm_import(&ready.asset, &ready.page, ready.original, ready.profile)
            }
            Err(failure) => writer.fail_import(slot.page_id, *failure),
        }
    });
    match committed {
        Ok(_) => Ok(()),
        // Aquí falló, pero otra importación sí pudo leerla: vale la suya.
        Err(StoreError::PageAlreadyImported { .. }) if prepared.is_err() => Ok(()),
        Err(error) if error.origin() == ErrorOrigin::Abandoned => Err(PipelineError::Cancelled),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use musubi_domain::stages::ingest::{IngestOptions, IngestSource};
    use musubi_domain::{SourceLanguage, TargetLanguage};
    use musubi_store::sha256;

    use super::super::{ImportRequest, create, reserve};
    use super::*;

    #[test]
    fn there_are_never_more_threads_than_pages_in_flight_or_cpu_tasks() {
        for (pages_in_flight, cpu_tasks, pages, workers) in [
            (2, 8, 10, 2),
            (8, 2, 10, 2),
            (8, 8, 3, 3),
            (1, 1, 10, 1),
            (2, 2, 0, 0),
        ] {
            let limits = ConcurrencyLimits::new(pages_in_flight, cpu_tasks).unwrap();
            assert_eq!(worker_count(limits, pages), workers);
        }
    }

    #[test]
    fn a_panic_while_decoding_is_a_damaged_page() {
        assert_eq!(decoding(|| 7), Ok(7));
        assert_eq!(
            decoding(|| -> u8 { panic!("pánico de prueba") }),
            Err(PageFailure::Damaged(AdapterFailure::Runtime))
        );
    }

    #[test]
    fn a_file_that_cannot_be_a_confirmed_page_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("1.png");
        std::fs::write(&path, b"cinco").unwrap();
        let cancel = CancellationToken::new();
        let found = |limit| fingerprint(&path, limit, &cancel).unwrap();
        assert_eq!(found(5), Some(sha256(b"cinco")));
        assert_eq!(found(4), None);
        let error = fingerprint(folder.path(), 5, &cancel).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn cancelling_stops_in_the_middle_of_a_file() {
        /// Flujo sin fin que se cancela tras el primer bloque.
        struct Endless<'a>(&'a CancellationToken, usize);
        impl Read for Endless<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.1 += 1;
                assert_eq!(self.1, 1, "se siguió leyendo");
                self.0.cancel();
                Ok(buffer.len())
            }
        }
        let cancel = CancellationToken::new();
        let reader = Endless(&cancel, 0);
        let cancel = &cancel;
        assert!(sha256_reader(Cancellable { reader, cancel }).is_err());
    }

    /// Otro hilo encontró un error y ya no hay quien confirme páginas.
    #[test]
    fn a_thread_stops_when_nobody_waits_for_its_pages() {
        struct Counted(AtomicUsize);
        impl Ingestor for Counted {
            fn enumerate(&self, _: &IngestRequest) -> Result<Vec<SourcePage>, IngestError> {
                unreachable!("las páginas ya están enumeradas")
            }
            fn load(
                &self,
                _: &IngestRequest,
                page: &SourcePage,
            ) -> Result<IngestedPage, IngestError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(IngestError::Page {
                    index: page.index,
                    failure: PageFailure::TooLarge,
                })
            }
        }
        let folder = tempfile::tempdir().unwrap();
        let request = ImportRequest {
            project: folder.path().join("cap01.musubi"),
            input: PathBuf::new(),
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let series = folder.path().join("s.sqlite");
        let (mut project, _) = create(&request.project, &series, &request).unwrap();
        let entries: Vec<Entry> = (0..)
            .zip(reserve(&mut project, 3).unwrap())
            .map(|(index, slot)| {
                let locator = SourceLocator::File(PathBuf::new());
                (slot, SourcePage { index, locator })
            })
            .collect();
        let ingestor = Counted(AtomicUsize::new(0));
        let importer = Importer {
            ingestor: &ingestor,
            request: &IngestRequest {
                source: IngestSource::ImageFolder(PathBuf::new()),
                options: IngestOptions::default(),
            },
            publisher: &project.publisher().unwrap(),
            chapter: project.chapter().unwrap().id,
            cancel: &CancellationToken::new(),
        };
        let (sender, results) = mpsc::channel();
        drop(results);
        importer.work(&Mutex::new(entries.into_iter()), &sender);
        assert_eq!(ingestor.0.into_inner(), 1);
    }
}
