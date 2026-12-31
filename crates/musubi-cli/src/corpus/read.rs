use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use musubi_pipeline::{
    BalloonMask, CancellationToken, Fingerprint, MaskError, MaskStats, PixelSize, RegionKind,
    TextMask, sha256, validate_mask_png,
};

use super::format::{
    BALLOONS_DIR, CorpusManifest, CorpusPageEntry, MANIFEST_FILE, MASKS_DIR,
    MAX_CHAPTER_JSON_BYTES, MAX_MANIFEST_BYTES, MAX_PAGE_JSON_BYTES, PageAnnotation, WireRect,
    WireRegion, validate_manifest, validate_page,
};
use super::{CorpusError, MaskRef};

const MAX_MASK_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Página leída y validada.
#[derive(Clone, PartialEq)]
pub struct LoadedPage {
    pub entry: CorpusPageEntry,
    pub annotation: PageAnnotation,
    /// Medidas de la máscara de texto, si está revisada.
    pub text_mask: Option<MaskStats>,
    /// Gris del globo de cada región, si la máscara de globos está revisada.
    /// `None` en una región sin globo.
    pub balloons: Option<Vec<Option<u8>>>,
    /// Nombres y huellas de las máscaras leídas.
    mask_digests: String,
}

// La anotación lleva el guion (§8).
impl fmt::Debug for LoadedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedPage")
            .field("number", &self.entry.number)
            .finish_non_exhaustive()
    }
}

/// Píxeles de las máscaras revisadas de una página.
pub(crate) struct PageMasks {
    pub(crate) text: Option<TextMask>,
    pub(crate) balloons: Option<BalloonMask>,
}

/// Capítulo leído y validado.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedCorpus {
    pub manifest: CorpusManifest,
    pub pages: Vec<LoadedPage>,
    /// Huella de la muestra: cambia si cambia cualquier anotación o máscara.
    pub sample: Fingerprint,
    /// Lo que ocupan sus `pages/NNN.json`.
    pub(crate) annotation_bytes: u64,
}

/// Lee y valida un capítulo del corpus.
///
/// Nadie más debe poder modificar la carpeta mientras tanto: entre comprobar un
/// archivo y abrirlo, otro programa podría sustituirlo por un enlace.
pub fn read_corpus_chapter(root: &Path) -> Result<LoadedCorpus, CorpusError> {
    read_chapter(root, &CancellationToken::new())
}

/// Como [`read_corpus_chapter`]. Se puede cancelar entre dos páginas: las máscaras de
/// un capítulo pueden ocupar mucho.
pub(crate) fn read_chapter(
    root: &Path,
    cancel: &CancellationToken,
) -> Result<LoadedCorpus, CorpusError> {
    let mut folder = Folder::open(root)?;
    let bytes = folder.read(MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
    let manifest: CorpusManifest =
        serde_json::from_slice(&bytes).map_err(|error| CorpusError::json(MANIFEST_FILE, &error))?;
    validate_manifest(&manifest)?;

    let mut pages = Vec::with_capacity(manifest.pages.len());
    let mut total = 0;
    for entry in &manifest.pages {
        if cancel.is_cancelled() {
            return Err(CorpusError::Cancelled);
        }
        let file = &entry.annotation_file;
        let bytes = folder.read(file, MAX_PAGE_JSON_BYTES)?;
        total += bytes.len() as u64;
        if total > MAX_CHAPTER_JSON_BYTES {
            return Err(CorpusError::ChapterTooLarge {
                limit: MAX_CHAPTER_JSON_BYTES,
            });
        }
        let annotation: PageAnnotation =
            serde_json::from_slice(&bytes).map_err(|error| CorpusError::json(file, &error))?;
        validate_page(entry, &annotation)?;
        let before_masks = folder.digests.len();
        let text_mask = folder.mask(
            entry,
            &entry.text_mask,
            "text_mask",
            MASKS_DIR,
            validate_mask_png,
        )?;
        let balloons = folder
            .mask(
                entry,
                &entry.balloon_mask,
                "balloon_mask",
                BALLOONS_DIR,
                BalloonMask::read,
            )?
            .map(|mask| assign_balloons(entry.number, &mask, &annotation.regions))
            .transpose()?;
        pages.push(LoadedPage {
            entry: entry.clone(),
            annotation,
            text_mask,
            balloons,
            mask_digests: folder.digests[before_masks..].to_owned(),
        });
    }
    Ok(LoadedCorpus {
        manifest,
        pages,
        sample: sha256(folder.digests.as_bytes()),
        annotation_bytes: total,
    })
}

/// Lee otra vez las máscaras de una página de [`read_chapter`], que no las conserva.
pub(crate) fn read_page_masks(root: &Path, page: &LoadedPage) -> Result<PageMasks, CorpusError> {
    let mut folder = Folder::open(root)?;
    let entry = &page.entry;
    let text = folder.mask(
        entry,
        &entry.text_mask,
        "text_mask",
        MASKS_DIR,
        TextMask::read,
    )?;
    let balloons = folder.mask(
        entry,
        &entry.balloon_mask,
        "balloon_mask",
        BALLOONS_DIR,
        BalloonMask::read,
    )?;
    // Si no son las mismas, la huella de la muestra no sería la de lo que se mide.
    if folder.digests != page.mask_digests {
        return Err(CorpusError::MasksChanged { page: entry.number });
    }
    Ok(PageMasks { text, balloons })
}

/// Comprueba que una imagen sea la que se anotó.
pub fn verify_corpus_page_image(
    entry: &CorpusPageEntry,
    image_bytes: &[u8],
) -> Result<(), CorpusError> {
    if sha256(image_bytes).to_hex() != entry.image_sha256 {
        return Err(CorpusError::ImageChanged { page: entry.number });
    }
    Ok(())
}

/// El globo de una región es el gris que más ocupa en su caja: en un texto
/// inclinado o en L, el centro puede quedar fuera.
fn assign_balloons(
    page: u32,
    mask: &BalloonMask,
    regions: &[WireRegion],
) -> Result<Vec<Option<u8>>, CorpusError> {
    let mut assigned = Vec::with_capacity(regions.len());
    for (position, region) in (1..).zip(regions) {
        let kind = RegionKind::from_wire_name(&region.kind);
        let WireRect {
            x,
            y,
            width,
            height,
        } = region.bbox;
        let value = mask.main_value(x, y, width, height);
        assigned.push(match kind {
            Some(RegionKind::DialogueBubble | RegionKind::ThoughtBubble) if value == 0 => {
                return Err(CorpusError::MissingBalloon { page, position });
            }
            // Un texto narrativo puede no tener recuadro.
            Some(
                RegionKind::DialogueBubble | RegionKind::ThoughtBubble | RegionKind::NarrationBox,
            ) => Some(value).filter(|value| *value != 0),
            _ => None,
        });
    }
    let used: BTreeSet<u8> = assigned.iter().copied().flatten().collect();
    // Suele ser un borde suavizado, que mezcla dos grises.
    if let Some(value) = mask.values().find(|value| !used.contains(value)) {
        return Err(CorpusError::StrayBalloon { page, value });
    }
    Ok(assigned)
}

struct Folder {
    /// Ruta real.
    root: PathBuf,
    digests: String,
}

impl Folder {
    fn open(root: &Path) -> Result<Self, CorpusError> {
        let name = "la carpeta del corpus";
        reject_link(root, name).map_err(CorpusError::read(name))??;
        Ok(Self {
            root: fs::canonicalize(root).map_err(CorpusError::read(name))?,
            digests: String::new(),
        })
    }

    fn mask<T>(
        &mut self,
        entry: &CorpusPageEntry,
        mask: &MaskRef,
        field: &'static str,
        folder: &'static str,
        decode: impl FnOnce(&[u8], PixelSize) -> Result<T, MaskError>,
    ) -> Result<Option<T>, CorpusError> {
        let page = entry.number;
        let Some(file) = mask.reviewed_file(page, field, folder)? else {
            return Ok(None);
        };
        let size = PixelSize::new(entry.work_size.width, entry.work_size.height)
            .map_err(|_| CorpusError::InvalidDimensions { page })?;
        let bytes = self.read(file, MAX_MASK_FILE_BYTES)?;
        decode(&bytes, size)
            .map(Some)
            .map_err(|source| CorpusError::InvalidMask {
                page,
                field,
                source,
            })
    }

    /// Lee un archivo de nombre ya validado y lo añade a la huella.
    fn read(&mut self, file: &str, limit: u64) -> Result<Vec<u8>, CorpusError> {
        let mut path = self.root.clone();
        for component in file.split('/') {
            path.push(component);
            reject_link(&path, file).map_err(CorpusError::read(file))??;
        }
        let real = fs::canonicalize(&path).map_err(CorpusError::read(file))?;
        let opened = File::open(&real).map_err(CorpusError::read(file))?;
        let metadata = opened.metadata().map_err(CorpusError::read(file))?;
        if !metadata.is_file() || !real.starts_with(&self.root) {
            return Err(CorpusError::NotAFile {
                file: file.to_owned(),
            });
        }
        let mut bytes = Vec::new();
        opened
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(CorpusError::read(file))?;
        if bytes.len() as u64 > limit {
            return Err(CorpusError::FileTooLarge {
                file: file.to_owned(),
                limit,
            });
        }
        let digest = sha256(&bytes).to_hex();
        self.digests.push_str(&format!("{file} {digest}\n"));
        Ok(bytes)
    }
}

/// Rechaza enlaces simbólicos y uniones. El error exterior es el de consultar
/// la ruta.
pub(crate) fn reject_link(
    path: &Path,
    name: &str,
) -> Result<Result<(), CorpusError>, std::io::Error> {
    let metadata = fs::symlink_metadata(path)?;
    Ok(if metadata.is_symlink() || is_reparse_point(&metadata) {
        Err(CorpusError::Link {
            what: name.to_owned(),
        })
    } else {
        Ok(())
    })
}

/// Sin seguir enlaces: uno roto también existe.
pub(crate) fn exists(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chapter_can_be_cancelled_between_pages() {
        let folder = tempfile::tempdir().unwrap();
        let manifest = serde_json::json!({
            "schema_version": 1, "alias": "cap-01", "split": "calibration",
            "source_language": "ja",
            "target_language": "es-419",
            "pages": [{
                "number": 1, "page_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "complete": false,
                "work_size": { "width": 10, "height": 10 }, "image_sha256": "0".repeat(64),
                "annotation_file": "pages/001.json",
                "physical_size_pt": { "width": 10.0, "height": 10.0 },
                "resolution_origin": "assumed",
                "text_mask": { "state": "todo", "file": null },
                "balloon_mask": { "state": "todo", "file": null },
            }],
        });
        fs::write(folder.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
        let cancel = CancellationToken::new();
        // Falta el archivo de la página.
        let missing = read_chapter(folder.path(), &cancel);
        assert!(
            matches!(missing, Err(CorpusError::Read { .. })),
            "{missing:?}"
        );
        cancel.cancel();
        let cancelled = read_chapter(folder.path(), &cancel);
        assert!(matches!(cancelled, Err(CorpusError::Cancelled)));
    }
}
