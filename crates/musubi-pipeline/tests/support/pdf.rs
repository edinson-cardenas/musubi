//! Doble del adaptador de PDF. Cada archivo es una marca de texto; sus páginas
//! se registran por la huella del archivo, así que dos copias con distinta
//! marca son dos documentos aunque tengan las mismas páginas.
//!
//! Lo usan también las pruebas de `musubi-cli`.

// Cada binario de pruebas usa solo una parte de este módulo.
#![allow(dead_code)]

use std::fs;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex};

use musubi_pipeline::{
    Fingerprint, IngestError, IngestRequest, IngestSource, IngestedPage, Ingestor, NormalizedImage,
    OpenedSource, PageFailure, PdfExtraction, PdfFailure, PdfPageInfo, PhysicalSize, PixelSize,
    ProfileOutcome, ResolutionOrigin, SourceLocator, SourcePage, sha256,
};

/// Página de un tono uniforme.
#[derive(Clone, Copy)]
pub struct Sheet {
    pub width: u32,
    pub height: u32,
    pub tone: u8,
    pub color: bool,
    pub width_pt: f32,
    pub height_pt: f32,
    pub failure: Option<PageFailure>,
    /// Al llegar a ella, el archivo entero deja de poder leerse.
    pub unreadable_source: bool,
    pub reduced_dpi: Option<NonZeroU32>,
    pub annotations: bool,
}

impl Sheet {
    /// Página gris reconocible por su ancho y su tono.
    pub fn numbered(number: u8) -> Self {
        Self {
            width: 10 * u32::from(number),
            height: 20,
            tone: 10 * number,
            color: false,
            width_pt: 100.0,
            height_pt: 200.0,
            failure: None,
            unreadable_source: false,
            reduced_dpi: None,
            annotations: false,
        }
    }

    pub fn failing(self, failure: PageFailure) -> Self {
        Self {
            failure: Some(failure),
            ..self
        }
    }
}

type Pages = Result<Vec<Sheet>, IngestError>;
type Hook = Arc<dyn Fn(u32) + Send + Sync>;

/// Se puede clonar: todas las copias comparten los documentos y lo leído.
#[derive(Clone, Default)]
pub struct FakePdf(Arc<State>);

#[derive(Default)]
struct State {
    documents: Mutex<Vec<(Fingerprint, Pages)>>,
    loaded: Mutex<Vec<u32>>,
    before: Mutex<Option<Hook>>,
}

impl FakePdf {
    /// Guarda un documento con esas páginas, o que falla al abrirse.
    pub fn save(&self, path: &Path, mark: &str, pages: Pages) -> Fingerprint {
        fs::write(path, mark).unwrap();
        let fingerprint = sha256(mark.as_bytes());
        let mut documents = self.0.documents.lock().unwrap();
        documents.push((fingerprint, pages));
        fingerprint
    }

    /// Lo que ocurre antes de leer cada página, por su índice.
    pub fn before(&self, hook: impl Fn(u32) + Send + Sync + 'static) {
        *self.0.before.lock().unwrap() = Some(Arc::new(hook));
    }

    /// Números de las páginas leídas desde la última llamada, en orden.
    pub fn take_loaded(&self) -> Vec<u32> {
        let mut loaded = std::mem::take(&mut *self.0.loaded.lock().unwrap());
        loaded.sort_unstable();
        loaded
    }
}

struct Document {
    state: Arc<State>,
    fingerprint: Fingerprint,
    sheets: Vec<Sheet>,
    pages: Vec<SourcePage>,
}

impl Ingestor for FakePdf {
    fn open(
        &self,
        request: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        let IngestSource::Pdf(path) = &request.source else {
            panic!("se esperaba un archivo");
        };
        let fingerprint = sha256(&fs::read(path).unwrap());
        if cancelled() {
            return Err(IngestError::Cancelled);
        }
        let documents = self.0.documents.lock().unwrap();
        let sheets = documents
            .iter()
            .rfind(|document| document.0 == fingerprint)
            .map_or(Err(IngestError::Pdf(PdfFailure::NotPdf)), |document| {
                document.1.clone()
            })?;
        let pages = (0..)
            .zip(&sheets)
            .map(|(index, _)| SourcePage {
                index,
                locator: SourceLocator::PdfPage(index),
            })
            .collect();
        Ok(Box::new(Document {
            state: Arc::clone(&self.0),
            fingerprint,
            sheets,
            pages,
        }))
    }
}

impl OpenedSource for Document {
    fn pages(&self) -> &[SourcePage] {
        &self.pages
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        Some(self.fingerprint)
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        let index = page.index;
        self.state.loaded.lock().unwrap().push(index + 1);
        let hook = self.state.before.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(index);
        }
        let sheet = self.sheets[index as usize];
        if sheet.unreadable_source {
            let cause = std::io::Error::other("privado");
            return Err(IngestError::UnreadableSource(cause.into()));
        }
        if let Some(failure) = sheet.failure {
            return Err(IngestError::Page { index, failure });
        }
        let size = PixelSize::new(sheet.width, sheet.height).unwrap();
        let pixels = (sheet.width * sheet.height) as usize;
        let image = if sheet.color {
            NormalizedImage::rgb8(size, vec![sheet.tone; pixels * 3])
        } else {
            NormalizedImage::gray8(size, vec![sheet.tone; pixels])
        };
        Ok(IngestedPage {
            image: image.unwrap(),
            physical: PhysicalSize::new(sheet.width_pt, sheet.height_pt).unwrap(),
            resolution: ResolutionOrigin::Declared,
            source_fingerprint: self.fingerprint,
            profile: ProfileOutcome::None,
            pdf: Some(PdfPageInfo {
                extraction: PdfExtraction::Rendered,
                reduced_dpi: sheet.reduced_dpi,
                annotations: sheet.annotations,
            }),
        })
    }
}
