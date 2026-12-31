//! Corpus de anotaciones: exportación y lectura validada (S2.4,
//! `docs/anotacion.md`).
//!
//! Un capítulo es un `manifest.json`, un JSON por página bajo `pages/` y, si se
//! han pintado, máscaras de texto bajo `masks/` y de globos bajo `balloons/`.
//! Puede venir de otra persona: al leerlo se acotan los tamaños, se rechazan
//! los campos desconocidos y los enlaces, y los errores no citan su contenido.

mod error;
mod export;
mod format;
mod read;

pub use error::CorpusError;
pub(crate) use export::enclosing_projects;
pub(crate) use export::export_command;
pub use export::{ExportSummary, export_annotations};
pub(crate) use format::MANIFEST_FILE;
pub use format::{
    CorpusManifest, CorpusPageEntry, CorpusSplit, MAX_ELEMENTS, MAX_MANIFEST_BYTES,
    MAX_PAGE_JSON_BYTES, MAX_PAGES, MAX_POLYGON_POINTS, MaskRef, MaskState, PageAnnotation,
    TextState, WirePanel, WirePhysicalSize, WirePixelSize, WirePoint, WireRect, WireRegion,
    WireResolutionOrigin, WireSourceText, validate_alias,
};
pub use read::{LoadedCorpus, LoadedPage, read_corpus_chapter, verify_corpus_page_image};
pub(crate) use read::{PageMasks, exists, read_chapter, read_page_masks, reject_link};
