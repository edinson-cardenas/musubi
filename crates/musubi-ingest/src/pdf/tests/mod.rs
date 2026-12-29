//! Pruebas de los PDF. Los documentos se generan con `lopdf` y los valores
//! esperados no usan el código que decide cómo se lee la página.

mod document;
mod extraction;
mod rendering;
mod samples;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use lopdf::{ObjectId, Stream, dictionary};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestOptions, IngestRequest, IngestSource, IngestedPage, Ingestor, OpenedSource,
    PageFailure, PdfExtraction, PdfPageInfo, UnsupportedVariant,
};
use musubi_domain::{Fingerprint, PixelFormat};
use pdfium_render::prelude::{Pdfium, PdfiumReader};
use tempfile::TempDir;

use super::testing::*;
use super::{PdfSource, turn};
use crate::LocalIngestor;
use crate::page::{LIMITS, Limits};
use crate::testing::Random;

const DAMAGED: PageFailure = PageFailure::Damaged(AdapterFailure::InvalidData);
const UNSUPPORTED: PageFailure = PageFailure::Unsupported(UnsupportedVariant::Format);
const NATIVE: PdfExtraction = PdfExtraction::NativeImage;
const RENDERED: PdfExtraction = PdfExtraction::Rendered;

/// Solo existe si este módulo se compila.
pub(super) const ARE_COMPILED: bool = true;

/// Documento abierto desde un archivo temporal.
struct Opened {
    source: Box<dyn OpenedSource>,
    path: PathBuf,
    // Se borra después de cerrar el documento.
    _folder: TempDir,
}

impl Opened {
    fn load(&self, index: usize) -> Result<IngestedPage, PageFailure> {
        self.source
            .load(&self.source.pages()[index])
            .map_err(|error| match error {
                IngestError::Page {
                    index: failed,
                    failure,
                } => {
                    assert_eq!(failed as usize, index);
                    failure
                }
                error => panic!("{error:?}"),
            })
    }

    #[track_caller]
    fn info(&self, index: usize) -> PdfPageInfo {
        self.load(index).unwrap().pdf.unwrap()
    }
}

fn request(path: &Path, dpi: u32) -> IngestRequest {
    IngestRequest {
        source: IngestSource::Pdf(path.to_path_buf()),
        options: IngestOptions {
            dpi: dpi.try_into().unwrap(),
        },
    }
}

fn try_open(bytes: &[u8], dpi: u32) -> Result<Opened, IngestError> {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("centinela.pdf");
    fs::write(&path, bytes).unwrap();
    let source = LocalIngestor::with_pdfium(library()).open(&request(&path, dpi), &|| false)?;
    Ok(Opened {
        source,
        path,
        _folder: folder,
    })
}

#[track_caller]
fn open_at(pdf: Pdf, dpi: u32) -> Opened {
    try_open(&pdf.bytes(), dpi).unwrap()
}

#[track_caller]
fn open(pdf: Pdf) -> Opened {
    open_at(pdf, 300)
}

/// Abre un documento sin pasar por un archivo.
fn open_reader(
    reader: impl PdfiumReader + 'static,
    dpi: u32,
    limits: Limits,
) -> Result<PdfSource, IngestError> {
    // Comprobar la huella en cada apertura es lento sin optimizar.
    static PDFIUM: OnceLock<&Pdfium> = OnceLock::new();
    let pdfium = PDFIUM.get_or_init(|| {
        let _turn = turn();
        super::library::load(Some(&library())).unwrap()
    });
    let fingerprint = Fingerprint::from_bytes([0; 32]);
    PdfSource::new(pdfium, reader, fingerprint, dpi.try_into().unwrap(), limits)
}

/// Formulario sin recorte que dibuja con `content` el objeto `name`.
fn form(pdf: &mut Pdf, name: &str, object: ObjectId, matrix: [f64; 6], content: &str) -> ObjectId {
    pdf.add(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => numbers(&[-1e4, -1e4, 1e4, 1e4]),
            "Matrix" => numbers(&matrix),
            "Resources" => dictionary! { "XObject" => dictionary! { name => object } },
        },
        content.as_bytes().to_vec(),
    ))
}

/// Dimensiones, formato y muestras.
fn pixels(page: &IngestedPage) -> (u32, u32, PixelFormat, &[u8]) {
    let image = page.image.as_image();
    let size = image.size();
    (
        size.width(),
        size.height(),
        image.format(),
        image.view().data(),
    )
}

fn physical(page: &IngestedPage) -> [f32; 2] {
    [page.physical.width_pt(), page.physical.height_pt()]
}

fn noise(count: usize) -> Vec<u8> {
    Random(7).bytes(count)
}
