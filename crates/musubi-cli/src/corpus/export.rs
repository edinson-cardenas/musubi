use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use clap::ArgMatches;
use musubi_pipeline::{
    AssetKey, FieldState, PageContent, Project, RegionGeometry, RegionKind, StoreError,
    is_device_path, open_project,
};
use serde::Serialize;

use super::CorpusError;
use super::format::{
    BALLOONS_DIR, CorpusManifest, CorpusPageEntry, CorpusSplit, MANIFEST_FILE, MASKS_DIR,
    MAX_CHAPTER_JSON_BYTES, MAX_MANIFEST_BYTES, MAX_PAGE_JSON_BYTES, MaskRef, PAGES_DIR,
    PageAnnotation, SCHEMA_VERSION, TextState, WirePanel, WirePhysicalSize, WirePixelSize,
    WirePoint, WireRect, WireRegion, WireSourceText, validate_alias, validate_manifest,
    validate_page,
};
use super::read::{exists, reject_link};
use crate::Session;
use crate::error::{CommandError, Exit};
use crate::labels::count;

const PROJECT_DATABASE: &str = "project.sqlite";

/// Resultado de una exportación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportSummary {
    pub pages: usize,
    pub regions: usize,
    pub panels: usize,
}

/// Comando `musubi export-annotations`.
pub(crate) fn export_command(
    matches: &ArgMatches,
    session: &mut Session<'_>,
) -> Result<Exit, CommandError> {
    let path = |name| {
        matches
            .get_one::<PathBuf>(name)
            .cloned()
            .unwrap_or_default()
    };
    let (project, out) = (path("project"), path("out"));
    let alias = matches
        .get_one::<String>("alias")
        .map(String::as_str)
        .unwrap_or_default();
    let split = matches
        .get_one::<CorpusSplit>("split")
        .copied()
        .unwrap_or(CorpusSplit::Calibration);
    if is_device_path(&out) {
        return Err(CommandError::DevicePath { option: "out" });
    }
    let (project, _) = session.check_location("El proyecto", &project)?;
    let (out, _) = session.locations.classify(&out);
    // Antes de abrir el proyecto, que puede tardar.
    validate_alias(alias)?;
    check_output(&out)?;
    let summary = export_annotations(&open_project(&project)?, &out, alias, split)?;
    writeln!(
        session.out,
        "Exportadas {} ({}, {}) bajo alias «{alias}» ({}).",
        count(summary.pages, "página", "páginas"),
        count(summary.regions, "región", "regiones"),
        count(summary.panels, "viñeta", "viñetas"),
        split.as_str()
    )?;
    Ok(Exit::Success)
}

/// Exporta las anotaciones de un proyecto con todas sus páginas importadas.
///
/// No modifica el proyecto ni archivos existentes. Todo se comprueba antes de
/// escribir, y `manifest.json` se guarda al final: sin él, la carpeta no se
/// puede leer.
pub fn export_annotations(
    project: &Project,
    out: &Path,
    alias: &str,
    split: CorpusSplit,
) -> Result<ExportSummary, CorpusError> {
    validate_alias(alias)?;
    check_output(out)?;
    let slots = project.import_slots()?;
    let (mut content, _) = project.load()?;
    if slots.is_empty() || content.pages.len() != slots.len() {
        return Err(CorpusError::IncompleteImport);
    }
    let target = project
        .applied_series()?
        .series()
        .style
        .for_chapter(&content.chapter.style)
        .target;
    content.pages.sort_by_key(|page| page.page.number());

    let width = content.pages.len().to_string().len().max(3);
    let mut summary = ExportSummary {
        pages: content.pages.len(),
        regions: 0,
        panels: 0,
    };
    let mut entries = Vec::with_capacity(summary.pages);
    let mut annotations = Vec::with_capacity(summary.pages);
    for page in &content.pages {
        let number = page.page.number().get();
        project
            .assets()
            .verify(AssetKey::from(*page.page.source()), None)
            .map_err(|error| match error {
                StoreError::MissingAsset | StoreError::CorruptAsset | StoreError::InvalidAsset => {
                    CorpusError::SourceUnavailable { page: number }
                }
                other => other.into(),
            })?;
        let annotation = annotate(page);
        summary.regions += annotation.regions.len();
        summary.panels += annotation.panels.len();
        entries.push(CorpusPageEntry {
            number,
            page_id: annotation.page_id.clone(),
            annotation_file: format!("{PAGES_DIR}/{number:0width$}.json"),
            image_sha256: annotation.image_sha256.clone(),
            work_size: annotation.work_size,
            physical_size_pt: annotation.physical_size_pt,
            resolution_origin: annotation.resolution_origin,
            complete: false,
            text_mask: MaskRef::TODO,
            balloon_mask: MaskRef::TODO,
        });
        annotations.push(annotation);
    }
    let manifest = CorpusManifest {
        schema_version: SCHEMA_VERSION,
        alias: alias.to_owned(),
        split,
        source_language: content.chapter.source_language.tag().to_owned(),
        target_language: target.tag().to_owned(),
        pages: entries,
    };

    // Lo que se exporta tiene que poder leerse, también por su tamaño.
    validate_manifest(&manifest)?;
    let mut files = Vec::with_capacity(summary.pages);
    let mut total = 0;
    for (entry, annotation) in manifest.pages.iter().zip(&annotations) {
        validate_page(entry, annotation)?;
        let bytes = render(&entry.annotation_file, annotation, MAX_PAGE_JSON_BYTES)?;
        total += bytes.len() as u64;
        if total > MAX_CHAPTER_JSON_BYTES {
            return Err(CorpusError::ChapterTooLarge {
                limit: MAX_CHAPTER_JSON_BYTES,
            });
        }
        files.push((entry.annotation_file.as_str(), bytes));
    }
    let manifest_bytes = render(MANIFEST_FILE, &manifest, MAX_MANIFEST_BYTES)?;
    let folders = [
        ("--out", out.to_owned()),
        (PAGES_DIR, out.join(PAGES_DIR)),
        (MASKS_DIR, out.join(MASKS_DIR)),
        (BALLOONS_DIR, out.join(BALLOONS_DIR)),
    ];
    for (name, folder) in &folders {
        check_folder(folder, name)?;
    }
    let mut names = files.iter().map(|(file, _)| *file).chain([MANIFEST_FILE]);
    if names.any(|file| exists(&out.join(file))) {
        return Err(CorpusError::OutputAlreadyExists);
    }

    for (name, folder) in &folders {
        fs::create_dir_all(folder).map_err(CorpusError::write(name))?;
    }
    write_chapter(out, &files, &manifest_bytes)?;
    tracing::debug!(
        split = split.as_str(),
        pages = summary.pages,
        regions = summary.regions,
        panels = summary.panels,
        "anotaciones exportadas"
    );
    Ok(summary)
}

/// El guion de un capítulo no puede acabar en un commit, ni dentro de un
/// proyecto.
fn check_output(out: &Path) -> Result<(), CorpusError> {
    let absolute = std::path::absolute(out).map_err(CorpusError::write("--out"))?;
    if fs::metadata(&absolute).is_ok_and(|metadata| !metadata.is_dir()) {
        return Err(CorpusError::OutputNotFolder {
            name: "--out".to_owned(),
        });
    }
    let folders = enclosing_folders(&absolute);
    if folders.iter().any(|folder| is_project(folder)) {
        return Err(CorpusError::OutputInsideProject);
    }
    // En un árbol de trabajo adicional, `.git` es un archivo.
    if folders
        .iter()
        .any(|folder| fs::symlink_metadata(folder.join(".git")).is_ok())
    {
        return Err(CorpusError::OutputInRepository);
    }
    Ok(())
}

/// Proyectos que contienen una ruta, exista o no.
pub(crate) fn enclosing_projects(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut folders = enclosing_folders(&std::path::absolute(path)?);
    folders.retain(|folder| is_project(folder));
    Ok(folders)
}

/// La ruta y todas las que la contienen, también por su ubicación real: una carpeta puede
/// ser una unión a otra que sí está en un repositorio.
fn enclosing_folders(absolute: &Path) -> Vec<PathBuf> {
    let real = absolute
        .ancestors()
        .find_map(|ancestor| fs::canonicalize(ancestor).ok());
    absolute
        .ancestors()
        .chain(real.iter().flat_map(|real| real.ancestors()))
        .map(Path::to_owned)
        .collect()
}

fn is_project(folder: &Path) -> bool {
    folder
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(OsStr::new("musubi")))
        || folder.join(PROJECT_DATABASE).is_file()
}

fn annotate(content: &PageContent) -> PageAnnotation {
    let page = &content.page;
    let (work, physical) = (page.dimensions().work(), page.dimensions().physical());
    let mut panels: Vec<_> = content.panels.iter().collect();
    panels.sort_by_key(|panel| (panel.reading_order(), panel.id()));
    let mut regions: Vec<_> = content.regions.iter().collect();
    regions.sort_by_key(|region| (region.reading_order(), region.id()));
    PageAnnotation {
        schema_version: SCHEMA_VERSION,
        page_id: page.id().to_string(),
        number: page.number().get(),
        work_size: WirePixelSize {
            width: work.width(),
            height: work.height(),
        },
        physical_size_pt: WirePhysicalSize {
            width: physical.width_pt(),
            height: physical.height_pt(),
        },
        resolution_origin: page.resolution().into(),
        image_sha256: page.source().fingerprint.to_hex(),
        panels: (1..)
            .zip(panels)
            .map(|(reading_order, panel)| {
                let (bbox, polygon) = shape(panel.geometry().value());
                WirePanel {
                    id: panel.id().to_string(),
                    reading_order,
                    bbox,
                    polygon,
                }
            })
            .collect(),
        regions: (1..)
            .zip(regions)
            .map(|(reading_order, region)| {
                let (bbox, polygon) = shape(region.geometry().value());
                let kind = *region.kind().value();
                let (state, value) = match region.source_text().state() {
                    FieldState::Unset => (TextState::Unset, None),
                    FieldState::Set(text) => {
                        (TextState::Set, Some(text.value().as_str().to_owned()))
                    }
                    FieldState::ClearedByHuman { .. } => (TextState::Cleared, None),
                };
                WireRegion {
                    id: region.id().to_string(),
                    panel_id: region.panel_id().value().map(ToString::to_string),
                    reading_order,
                    kind: kind.wire_name().to_owned(),
                    // Al cambiar de tipo, el proyecto conserva el tratamiento
                    // que tenía como texto de fondo.
                    background: region
                        .background()
                        .value()
                        .filter(|_| kind == RegionKind::BackgroundText)
                        .map(|treatment| treatment.wire_name().to_owned()),
                    bbox,
                    polygon,
                    source_text: WireSourceText { state, value },
                }
            })
            .collect(),
    }
}

fn shape(geometry: &RegionGeometry) -> (WireRect, Option<Vec<WirePoint>>) {
    let bbox = geometry.bbox();
    let polygon = geometry.polygon().map(|polygon| {
        polygon
            .points()
            .iter()
            .map(|point| WirePoint {
                x: point.x(),
                y: point.y(),
            })
            .collect()
    });
    let bbox = WireRect {
        x: bbox.x(),
        y: bbox.y(),
        width: bbox.width(),
        height: bbox.height(),
    };
    (bbox, polygon)
}

fn render(file: &str, value: &impl Serialize, limit: u64) -> Result<Vec<u8>, CorpusError> {
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| CorpusError::json(file, &error))?;
    if bytes.len() as u64 > limit {
        return Err(CorpusError::FileTooLarge {
            file: file.to_owned(),
            limit,
        });
    }
    Ok(bytes)
}

/// Una carpeta de salida puede no existir, pero no ser un enlace ni un archivo.
fn check_folder(path: &Path, name: &str) -> Result<(), CorpusError> {
    if !exists(path) {
        return Ok(());
    }
    reject_link(path, name).map_err(CorpusError::write(name))??;
    if !path.is_dir() {
        return Err(CorpusError::OutputNotFolder {
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// El manifiesto va al final: si algo falla antes, no da por bueno el resto.
fn write_chapter(
    out: &Path,
    pages: &[(&str, Vec<u8>)],
    manifest: &[u8],
) -> Result<(), CorpusError> {
    for (file, bytes) in pages {
        write_new(out, file, bytes)?;
    }
    write_new(out, MANIFEST_FILE, manifest)
}

/// Guarda un archivo completo o nada, sin sustituir otro.
fn write_new(out: &Path, file: &str, bytes: &[u8]) -> Result<(), CorpusError> {
    let target = out.join(file);
    let folder = target.parent().unwrap_or(out);
    let saved = tempfile::Builder::new()
        .prefix(".musubi-export-")
        .tempfile_in(folder)
        .and_then(|mut temporary| {
            temporary.write_all(bytes)?;
            temporary.as_file().sync_all()?;
            Ok(temporary.persist_noclobber(&target)?)
        });
    match saved {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            Err(CorpusError::OutputAlreadyExists)
        }
        Err(error) => Err(CorpusError::write(file)(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_page_leaves_no_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path();
        // La carpeta de la segunda no existe.
        let pages = [("001.json", vec![1]), ("falta/002.json", vec![2])];
        let error = write_chapter(out, &pages, b"{}").unwrap_err();
        assert!(matches!(error, CorpusError::Write { file, .. } if file == "falta/002.json"));
        assert_eq!(fs::read(out.join("001.json")).unwrap(), [1]);
        assert_eq!(fs::read_dir(out).unwrap().count(), 1);
        write_chapter(out, &pages[..0], b"{}").unwrap();
        assert!(out.join(MANIFEST_FILE).is_file());
    }
}
