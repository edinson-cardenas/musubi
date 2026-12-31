//! Capítulos de la carpeta de `--dataset` (`docs/anotacion.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use musubi_pipeline::{CancellationToken, PipelineError, SourceLanguage};

use super::error::BenchError;
use crate::corpus::{
    CorpusError, CorpusSplit, LoadedCorpus, LoadedPage, MANIFEST_FILE, exists, read_chapter,
    reject_link,
};
use crate::error::CommandError;

// Las anotaciones de todos los capítulos se conservan en memoria a la vez.
const MAX_CHAPTERS: usize = 100;
const MAX_ANNOTATION_BYTES: u64 = 256 * 1024 * 1024;

/// Capítulo leído y validado.
pub(super) struct Chapter {
    pub(super) root: PathBuf,
    pub(super) corpus: LoadedCorpus,
    pub(super) language: SourceLanguage,
}

impl Chapter {
    pub(super) fn alias(&self) -> &str {
        &self.corpus.manifest.alias
    }

    pub(super) const fn split(&self) -> CorpusSplit {
        self.corpus.manifest.split
    }

    /// Páginas terminadas: las únicas que se miden.
    pub(super) fn complete(&self) -> impl Iterator<Item = &LoadedPage> {
        self.corpus.pages.iter().filter(|page| page.entry.complete)
    }

    pub(super) fn incomplete(&self) -> usize {
        self.corpus.pages.len() - self.complete().count()
    }

    pub(super) fn error(&self, error: CorpusError) -> CommandError {
        in_chapter(format!("«{}»", self.alias()), error)
    }
}

fn in_chapter(chapter: String, error: CorpusError) -> CommandError {
    match error {
        CorpusError::Cancelled => PipelineError::Cancelled.into(),
        error => BenchError::Chapter { chapter, error }.into(),
    }
}

/// Lee un capítulo, o todos los de `calibration` y `evaluation`.
pub(super) fn read(root: &Path, cancel: &CancellationToken) -> Result<Vec<Chapter>, CommandError> {
    let mut found = Vec::new();
    // Sin seguir enlaces: al leerlos se rechazan.
    if exists(&root.join(MANIFEST_FILE)) {
        found.push((root.to_owned(), None, "El capítulo de --dataset".to_owned()));
    } else {
        for split in [CorpusSplit::Calibration, CorpusSplit::Evaluation] {
            for (position, folder) in (1..).zip(folders(&root.join(split.as_str()), split)?) {
                // Su nombre podría ser un título.
                let name = folder_name(position, split);
                found.push((folder, Some(split), name));
            }
        }
    }
    if found.is_empty() {
        return Err(BenchError::NoChapters.into());
    }
    if found.len() > MAX_CHAPTERS {
        return Err(BenchError::TooManyChapters {
            limit: MAX_CHAPTERS,
        }
        .into());
    }
    let mut chapters = Vec::with_capacity(found.len());
    let mut total = 0;
    for (root, split, name) in found {
        let corpus =
            read_chapter(&root, cancel).map_err(|error| in_chapter(name.clone(), error))?;
        if split.is_some_and(|split| split != corpus.manifest.split) {
            return Err(BenchError::WrongSplit {
                alias: corpus.manifest.alias,
            }
            .into());
        }
        total += corpus.annotation_bytes;
        if total > MAX_ANNOTATION_BYTES {
            return Err(BenchError::TooManyAnnotations {
                limit: MAX_ANNOTATION_BYTES,
            }
            .into());
        }
        let language = SourceLanguage::from_tag(&corpus.manifest.source_language)
            .ok_or_else(|| in_chapter(name, CorpusError::InvalidSourceLanguage))?;
        chapters.push(Chapter {
            root,
            corpus,
            language,
        });
    }
    check_independent(&chapters)?;
    Ok(chapters)
}

/// Carpetas de una partición, por su nombre. Puede no existir.
fn folders(partition: &Path, split: CorpusSplit) -> Result<Vec<PathBuf>, CommandError> {
    if !exists(partition) {
        return Ok(Vec::new());
    }
    reject_link(partition, split.as_str())
        .map_err(|error| unreadable(&error))?
        .map_err(|error| in_chapter("El corpus".to_owned(), error))?;
    let mut folders = Vec::new();
    for entry in fs::read_dir(partition).map_err(|error| unreadable(&error))? {
        let entry = entry.map_err(|error| unreadable(&error))?;
        let kind = entry.file_type().map_err(|error| unreadable(&error))?;
        if !kind.is_file() {
            folders.push(entry.path());
        }
    }
    folders.sort();
    for (position, folder) in (1..).zip(&folders) {
        let name = folder_name(position, split);
        reject_link(folder, &name)
            .map_err(|error| unreadable(&error))?
            .map_err(|error| in_chapter("El corpus".to_owned(), error))?;
    }
    Ok(folders)
}

fn folder_name(position: usize, split: CorpusSplit) -> String {
    format!("La carpeta {position} de {}", split.as_str())
}

fn unreadable(error: &io::Error) -> BenchError {
    BenchError::ReadDataset { kind: error.kind() }
}

/// Un capítulo entero va a una partición (§8), y ninguna página cuenta dos veces.
fn check_independent(chapters: &[Chapter]) -> Result<(), BenchError> {
    let mut aliases = BTreeSet::new();
    let mut images: BTreeMap<&str, (&str, u32)> = BTreeMap::new();
    for chapter in chapters {
        let alias = chapter.alias();
        // Windows no distingue mayúsculas en los nombres de carpeta.
        if !aliases.insert(alias.to_ascii_lowercase()) {
            return Err(BenchError::RepeatedAlias {
                alias: alias.to_owned(),
            });
        }
        for page in &chapter.corpus.pages {
            // Dos páginas en blanco pueden ser iguales.
            if page.annotation.regions.is_empty() {
                continue;
            }
            let this = (alias, page.entry.number);
            if let Some((other, other_page)) = images.insert(&page.entry.image_sha256, this) {
                return Err(BenchError::RepeatedImage {
                    alias: alias.to_owned(),
                    page: page.entry.number,
                    other: other.to_owned(),
                    other_page,
                });
            }
        }
    }
    Ok(())
}
