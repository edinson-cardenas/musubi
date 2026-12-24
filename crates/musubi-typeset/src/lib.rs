//! Temporary PDF exporter for the S0.3 draft pipeline.

use std::fmt;
use std::io::{self, BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};

use lopdf::content::{Content, Operation};
use lopdf::{Document, Encoding, Object, ObjectId, Stream, StringFormat, dictionary};
use tempfile::NamedTempFile;
use thiserror::Error;

const DRAFT_MARK: &str = "BORRADOR";
/// Identifies temporary files that an interrupted export may leave behind.
const TEMPORARY_PREFIX: &str = ".musubi-draft-";
const POINTS_PER_PIXEL: f32 = 72.0 / 150.0;
const MAX_PAGE_BYTES: usize = 128 * 1024 * 1024;
const MAX_DOCUMENT_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const MAX_PAGE_SIDE_PT: f32 = 14_400.0;
const LABEL_FONT_SIZE: f32 = 10.0;

/// `Debug` omits the image and the label text so that they never reach a log.
pub struct DraftPage {
    /// Encoded PNG file.
    pub image: Vec<u8>,
    pub labels: Vec<DraftLabel>,
}

impl fmt::Debug for DraftPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DraftPage")
            .field("image_bytes", &self.image.len())
            .field("label_count", &self.labels.len())
            .finish()
    }
}

/// `Debug` omits the text so that it never reaches a log.
pub struct DraftLabel {
    pub text: String,
    /// Horizontal offset in source pixels from the left of the page.
    pub x: f32,
    /// Vertical offset in source pixels from the top of the page.
    pub y: f32,
}

impl fmt::Debug for DraftLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DraftLabel")
            .field("x", &self.x)
            .field("y", &self.y)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Error)]
pub enum DraftError {
    #[error("el borrador requiere al menos una página")]
    EmptyDraft,
    #[error("se esperaba una ruta de salida para un PDF: {0}")]
    InvalidOutput(PathBuf),
    #[error("no se pudo decodificar el PNG de la página {page}: {source}")]
    DecodeImage {
        page: usize,
        source: png::DecodingError,
    },
    #[error("el PNG de la página {page} supera el tamaño admitido para una página del borrador")]
    PageTooLarge { page: usize },
    #[error("el tipo de color del PNG convertido de la página {page} no es compatible")]
    UnsupportedImage { page: usize },
    #[error("las imágenes del borrador superan el tamaño admitido para el documento")]
    DocumentTooLarge,
    #[error("la etiqueta {label} de la página {page} tiene coordenadas fuera de la imagen")]
    InvalidLabelPosition { page: usize, label: usize },
    #[error(
        "la etiqueta {label} de la página {page} contiene caracteres incompatibles con el borrador"
    )]
    UnsupportedText { page: usize, label: usize },
    #[error("no se pudo componer el PDF borrador: {0}")]
    BuildPdf(#[from] lopdf::Error),
    #[error("no se pudo guardar el PDF borrador en {path}: {source}")]
    SavePdf {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Writes the pages in the supplied order and returns the marked PDF path.
///
/// Each page is requested only after the source image of the previous one has
/// been released. An error in any page, including one returned by the iterator,
/// stops the export before anything is written. Page numbers in errors start at 1.
///
/// The provisional exporter uses the standard PDF Helvetica fonts with
/// WinAnsi encoding. Every page is marked visibly as a draft.
pub fn write_draft<E: From<DraftError>>(
    pages: impl IntoIterator<Item = Result<DraftPage, E>>,
    output: &Path,
) -> Result<PathBuf, E> {
    let output = draft_output_path(output)?;
    let mut draft = DraftDocument::new();
    for page in pages {
        draft.add_page(page?)?;
    }
    draft.save(&output)?;
    Ok(output)
}

struct DraftDocument {
    doc: Document,
    parent_id: ObjectId,
    label_font_id: ObjectId,
    badge_font_id: ObjectId,
    page_ids: Vec<ObjectId>,
    remaining_image_bytes: usize,
}

impl DraftDocument {
    fn new() -> Self {
        let mut doc = Document::with_version("1.5");
        let parent_id = doc.new_object_id();
        let label_font_id = add_font(&mut doc, "Helvetica");
        let badge_font_id = add_font(&mut doc, "Helvetica-Bold");
        Self {
            doc,
            parent_id,
            label_font_id,
            badge_font_id,
            page_ids: Vec::new(),
            remaining_image_bytes: MAX_DOCUMENT_IMAGE_BYTES,
        }
    }

    fn add_page(&mut self, page: DraftPage) -> Result<(), DraftError> {
        let page_number = self.page_ids.len() + 1;
        let DraftPage { image, labels } = page;
        let decoded = read_image(&image, page_number, self.remaining_image_bytes)?;
        drop(image);
        self.remaining_image_bytes -= decoded.decoded_bytes;
        let width = decoded.width as f32 * POINTS_PER_PIXEL;
        let height = decoded.height as f32 * POINTS_PER_PIXEL;
        let content = page_content(&labels, page_number, width, height)?;
        let mut image_stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => i64::from(decoded.width),
                "Height" => i64::from(decoded.height),
                "ColorSpace" => decoded.color_space,
                "BitsPerComponent" => 8,
            },
            decoded.pixels,
        );
        image_stream.compress()?;
        let image_id = self.doc.add_object(image_stream);
        let contents_id = self.doc.add_object(Stream::new(dictionary! {}, content));
        self.page_ids.push(self.doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => self.parent_id,
            "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "PageImage" => image_id },
                "Font" => dictionary! {
                    "Label" => self.label_font_id,
                    "Badge" => self.badge_font_id,
                },
            },
            "Contents" => contents_id,
        }));
        Ok(())
    }

    fn save(self, output: &Path) -> Result<(), DraftError> {
        let Self {
            mut doc,
            parent_id,
            page_ids,
            ..
        } = self;
        if page_ids.is_empty() {
            return Err(DraftError::EmptyDraft);
        }
        doc.objects.insert(
            parent_id,
            dictionary! {
                "Type" => "Pages",
                "Count" => page_ids.len() as i64,
                "Kids" => page_ids.into_iter().map(Object::from).collect::<Vec<_>>(),
            }
            .into(),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => parent_id });
        let info_id = doc.add_object(dictionary! {
            "Title" => Object::string_literal(format!("Musubi - {DRAFT_MARK}")),
            "Subject" => Object::string_literal(DRAFT_MARK),
            "Producer" => Object::string_literal("Musubi"),
        });
        doc.trailer.set("Root", catalog_id);
        doc.trailer.set("Info", info_id);
        save_pdf(&mut doc, output)
    }
}

/// Returns the path where [`write_draft`] saves the draft requested as `output`,
/// without accessing the file system.
///
/// ```
/// use std::path::Path;
///
/// let marked = musubi_typeset::draft_output_path(Path::new("cap01.pdf"))?;
/// assert_eq!(marked, Path::new("cap01-BORRADOR.pdf"));
/// # Ok::<(), musubi_typeset::DraftError>(())
/// ```
pub fn draft_output_path(output: &Path) -> Result<PathBuf, DraftError> {
    let stem = output
        .file_stem()
        .filter(|stem| !stem.is_empty())
        .ok_or_else(|| DraftError::InvalidOutput(output.to_owned()))?;
    if let Some(extension) = output.extension()
        && !extension.eq_ignore_ascii_case("pdf")
    {
        return Err(DraftError::InvalidOutput(output.to_owned()));
    }
    let mut filename = stem.to_os_string();
    if !stem.to_string_lossy().contains(DRAFT_MARK) {
        filename.push(format!("-{DRAFT_MARK}"));
    }
    filename.push(".pdf");
    Ok(output.with_file_name(filename))
}

fn save_pdf(doc: &mut Document, output: &Path) -> Result<(), DraftError> {
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let save_error = |source| DraftError::SavePdf {
        path: output.to_owned(),
        source,
    };
    write_temporary(doc, parent)
        .map_err(save_error)?
        .persist(output)
        .map_err(|error| save_error(error.error))?;
    Ok(())
}

/// Writes the complete PDF next to its destination, ready to be renamed.
fn write_temporary(doc: &mut Document, folder: &Path) -> io::Result<NamedTempFile> {
    let mut temporary = tempfile::Builder::new()
        .prefix(TEMPORARY_PREFIX)
        .tempfile_in(folder)?;
    {
        let mut writer = BufWriter::new(temporary.as_file_mut());
        doc.save_to(&mut writer)?;
        writer.flush()?;
    }
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

struct PageImage {
    width: u32,
    height: u32,
    decoded_bytes: usize,
    color_space: &'static str,
    pixels: Vec<u8>,
}

fn read_image(
    image: &[u8],
    page: usize,
    remaining_image_bytes: usize,
) -> Result<PageImage, DraftError> {
    let decode_error = |source| DraftError::DecodeImage { page, source };
    let mut decoder = png::Decoder::new(Cursor::new(image));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(decode_error)?;
    let byte_count = reader
        .output_buffer_size()
        .filter(|&size| size <= MAX_PAGE_BYTES)
        .ok_or(DraftError::PageTooLarge { page })?;
    let max_side_pixels = (MAX_PAGE_SIDE_PT / POINTS_PER_PIXEL) as u32;
    if reader.info().width > max_side_pixels || reader.info().height > max_side_pixels {
        return Err(DraftError::PageTooLarge { page });
    }
    if byte_count > remaining_image_bytes {
        return Err(DraftError::DocumentTooLarge);
    }
    let mut pixels = vec![0; byte_count];
    let frame = reader.next_frame(&mut pixels).map_err(decode_error)?;
    pixels.truncate(frame.buffer_size());
    let (color_space, pixels) = match frame.color_type {
        png::ColorType::Rgb => ("DeviceRGB", pixels),
        png::ColorType::Rgba => ("DeviceRGB", flatten_alpha(&pixels, 4)),
        png::ColorType::Grayscale => ("DeviceGray", pixels),
        png::ColorType::GrayscaleAlpha => ("DeviceGray", flatten_alpha(&pixels, 2)),
        png::ColorType::Indexed => return Err(DraftError::UnsupportedImage { page }),
    };
    Ok(PageImage {
        width: frame.width,
        height: frame.height,
        decoded_bytes: byte_count,
        color_space,
        pixels,
    })
}

fn flatten_alpha(pixels: &[u8], channels: usize) -> Vec<u8> {
    let mut flattened = Vec::with_capacity(pixels.len() / channels * (channels - 1));
    for pixel in pixels.chunks_exact(channels) {
        let (alpha, components) = pixel.split_last().expect("a pixel contains alpha");
        let alpha = u16::from(*alpha);
        for &value in components {
            flattened.push(((u16::from(value) * alpha + 255 * (255 - alpha) + 127) / 255) as u8);
        }
    }
    flattened
}

fn add_font(doc: &mut Document, name: &str) -> ObjectId {
    doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => name,
        "Encoding" => "WinAnsiEncoding",
    })
}

fn page_content(
    labels: &[DraftLabel],
    page_number: usize,
    width: f32,
    height: f32,
) -> Result<Vec<u8>, DraftError> {
    let mut operations = vec![
        Operation::new("q", vec![]),
        Operation::new(
            "cm",
            vec![
                width.into(),
                0.into(),
                0.into(),
                height.into(),
                0.into(),
                0.into(),
            ],
        ),
        Operation::new("Do", vec![Object::Name(b"PageImage".to_vec())]),
        Operation::new("Q", vec![]),
    ];
    for (index, label) in labels.iter().enumerate() {
        let x = label.x * POINTS_PER_PIXEL;
        let y = label.y * POINTS_PER_PIXEL;
        if !(0.0..width).contains(&x) || !(0.0..height).contains(&y) {
            return Err(DraftError::InvalidLabelPosition {
                page: page_number,
                label: index + 1,
            });
        }
        let encoding = Encoding::SimpleEncoding(b"WinAnsiEncoding");
        let text = encoding.string_to_bytes(&label.text);
        if encoding.bytes_to_string(&text)? != label.text {
            return Err(DraftError::UnsupportedText {
                page: page_number,
                label: index + 1,
            });
        }
        let font_size = LABEL_FONT_SIZE.min((height - y) * 0.8).min(width * 0.10);
        operations.extend(text_operations(
            b"Label",
            font_size,
            x,
            height - y - font_size,
            text,
        ));
    }

    let badge_font_size = 18.0_f32.min(width / 8.0).min(height / 5.0);
    let badge_width = badge_font_size * 6.6;
    let badge_height = badge_font_size * 1.5;
    let badge_x = (width - badge_width) / 2.0;
    let badge_y = height - badge_height - badge_font_size * 0.35;
    operations.extend([
        Operation::new("q", vec![]),
        Operation::new(
            "rg",
            vec![0.55_f32.into(), 0.08_f32.into(), 0.11_f32.into()],
        ),
        Operation::new(
            "re",
            vec![
                badge_x.into(),
                badge_y.into(),
                badge_width.into(),
                badge_height.into(),
            ],
        ),
        Operation::new("f", vec![]),
        Operation::new("g", vec![1.into()]),
    ]);
    operations.extend(text_operations(
        b"Badge",
        badge_font_size,
        badge_x + badge_font_size * 0.40,
        badge_y + badge_font_size * 0.41,
        DRAFT_MARK.as_bytes().to_vec(),
    ));
    operations.push(Operation::new("Q", vec![]));
    Ok(Content { operations }.encode()?)
}

fn text_operations(font: &[u8], size: f32, x: f32, y: f32, text: Vec<u8>) -> [Operation; 5] {
    [
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec![Object::Name(font.to_vec()), size.into()]),
        Operation::new("Td", vec![x.into(), y.into()]),
        Operation::new("Tj", vec![Object::String(text, StringFormat::Literal)]),
        Operation::new("ET", vec![]),
    ]
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::error::Error;

    use super::*;

    type TestResult = Result<(), Box<dyn Error>>;

    #[derive(Debug, Error)]
    enum CallerError {
        #[error("lectura interrumpida")]
        Source,
        #[error(transparent)]
        Draft(#[from] DraftError),
    }

    fn png_image(width: u32, height: u32) -> Vec<u8> {
        let mut image = Vec::new();
        let mut encoder = png::Encoder::new(&mut image, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![128; (width * height * 4) as usize])
            .unwrap();
        image
    }

    fn page(width: u32, text: &str) -> DraftPage {
        DraftPage {
            image: png_image(width, 150),
            labels: vec![DraftLabel {
                text: text.into(),
                x: 20.0,
                y: 70.0,
            }],
        }
    }

    fn write(pages: Vec<DraftPage>, output: &Path) -> Result<PathBuf, DraftError> {
        write_draft(pages.into_iter().map(Ok::<_, DraftError>), output)
    }

    #[test]
    fn preserves_order_mark_name_and_metadata() -> TestResult {
        let directory = tempfile::tempdir()?;
        let labels = ["¡Qué alegría, señor!", "Segunda página", "Tercera página"];
        let widths = [300, 200, 250];
        let pages = widths.into_iter().zip(labels).map(|(w, l)| page(w, l));
        let output = write(pages.collect(), &directory.path().join("capítulo.pdf"))?;
        assert_eq!(output, directory.path().join("capítulo-BORRADOR.pdf"));
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);

        let pdf = Document::load(&output)?;
        let pages = pdf.get_pages();
        assert_eq!(pages.len(), 3);
        for (index, (&number, &page_id)) in pages.iter().enumerate() {
            let text = pdf.extract_text(&[number])?;
            for (label_index, label) in labels.iter().enumerate() {
                assert_eq!(text.contains(label), label_index == index);
            }
            assert!(text.contains(DRAFT_MARK));
            let media_box = pdf.get_dictionary(page_id)?.get(b"MediaBox")?.as_array()?;
            let expected = widths[index] as f32 * POINTS_PER_PIXEL;
            assert!((media_box[2].as_float()? - expected).abs() < 0.01);
        }

        let info = pdf.get_dictionary(pdf.trailer.get(b"Info")?.as_reference()?)?;
        for (key, value) in [
            ("Title", "Musubi - BORRADOR"),
            ("Subject", "BORRADOR"),
            ("Producer", "Musubi"),
        ] {
            assert_eq!(info.get(key.as_bytes())?.as_str()?, value.as_bytes());
        }
        Ok(())
    }

    #[test]
    fn requests_each_page_after_releasing_the_previous_one() -> TestResult {
        let directory = tempfile::tempdir()?;
        let requested = Cell::new(0);
        // The invalid second page must stop the export before the third is requested.
        let pages = std::iter::from_fn(|| {
            requested.set(requested.get() + 1);
            Some(Ok::<_, DraftError>(match requested.get() {
                2 => DraftPage {
                    image: b"invalid PNG".to_vec(),
                    labels: vec![],
                },
                _ => page(300, "Texto"),
            }))
        });
        assert!(matches!(
            write_draft(pages, &directory.path().join("salida.pdf")),
            Err(DraftError::DecodeImage { page: 2, .. })
        ));
        assert_eq!(requested.get(), 2);
        Ok(())
    }

    #[test]
    fn iterator_error_leaves_no_output_or_temporary_file() -> TestResult {
        let directory = tempfile::tempdir()?;
        let pages = [Ok(page(300, "Texto")), Err(CallerError::Source)];
        assert!(matches!(
            write_draft(pages, &directory.path().join("salida.pdf")),
            Err(CallerError::Source)
        ));
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn page_failure_preserves_the_previous_draft() -> TestResult {
        let directory = tempfile::tempdir()?;
        let requested = directory.path().join("capítulo.pdf");
        let marked = write(vec![page(300, "Texto")], &requested)?;
        let original = std::fs::read(&marked)?;

        let mut truncated = page(300, "Texto");
        truncated.image.truncate(truncated.image.len() / 2);
        assert!(write(vec![page(300, "Texto"), truncated], &requested).is_err());
        assert_eq!(std::fs::read(marked)?, original);
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn page_errors_report_the_page_number() -> TestResult {
        let directory = tempfile::tempdir()?;
        let output = directory.path().join("salida.pdf");
        let invalid = DraftPage {
            image: b"invalid PNG".to_vec(),
            labels: vec![],
        };
        let too_wide = DraftPage {
            image: png_image(30_001, 1),
            labels: vec![],
        };
        let mut misplaced = page(300, "Texto");
        misplaced.labels[0].x = 300.0;
        let unsupported = page(300, "結び");

        for failing in [invalid, too_wide, misplaced, unsupported] {
            let error = write(vec![page(300, "Texto"), failing], &output).unwrap_err();
            assert!(error.to_string().contains("página 2"), "{error}");
        }
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn rejects_empty_drafts_and_images_over_the_document_limit() -> TestResult {
        let directory = tempfile::tempdir()?;
        assert!(matches!(
            write(vec![], &directory.path().join("salida.pdf")),
            Err(DraftError::EmptyDraft)
        ));
        assert!(matches!(
            read_image(&png_image(300, 150), 1, 100),
            Err(DraftError::DocumentTooLarge)
        ));
        Ok(())
    }

    #[test]
    fn document_limit_counts_the_images_of_previous_pages() -> TestResult {
        let image_bytes = 300 * 150 * 4;
        let mut draft = DraftDocument::new();
        // Each page fits on its own, but not both.
        draft.remaining_image_bytes = 2 * image_bytes - 1;
        draft.add_page(page(300, "Primera"))?;
        assert!(matches!(
            draft.add_page(page(300, "Segunda")),
            Err(DraftError::DocumentTooLarge)
        ));
        Ok(())
    }

    #[test]
    fn debug_shows_neither_text_nor_image_bytes() {
        let page = DraftPage {
            image: vec![211, 223, 227],
            labels: vec![DraftLabel {
                text: "CENTINELA".into(),
                x: 20.0,
                y: 70.0,
            }],
        };
        assert_eq!(
            format!("{page:?}"),
            "DraftPage { image_bytes: 3, label_count: 1 }"
        );
        assert_eq!(
            format!("{:?}", page.labels),
            "[DraftLabel { x: 20.0, y: 70.0, .. }]"
        );
    }

    #[test]
    fn temporary_file_is_recognizable_and_next_to_the_output() -> TestResult {
        let directory = tempfile::tempdir()?;
        let temporary = write_temporary(&mut DraftDocument::new().doc, directory.path())?;
        assert_eq!(temporary.path().parent(), Some(directory.path()));
        let name = temporary.path().file_name().unwrap().to_string_lossy();
        assert!(name.starts_with(".musubi-draft-"), "{name}");
        Ok(())
    }

    #[test]
    fn output_path_is_known_without_writing() -> TestResult {
        let directory = tempfile::tempdir()?;
        for (requested, saved) in [
            ("cap01.pdf", "cap01-BORRADOR.pdf"),
            ("cap02", "cap02-BORRADOR.pdf"),
            ("cap03-BORRADOR.PDF", "cap03-BORRADOR.pdf"),
        ] {
            let requested = directory.path().join(requested);
            let marked = draft_output_path(&requested)?;
            assert_eq!(marked, directory.path().join(saved));
            assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);

            assert_eq!(write(vec![page(300, "Texto")], &requested)?, marked);
            std::fs::remove_file(marked)?;
        }
        Ok(())
    }

    #[test]
    fn checks_the_output_before_requesting_pages() {
        let pages = std::iter::from_fn(|| -> Option<Result<DraftPage, DraftError>> {
            panic!("no page should be requested")
        });
        assert!(matches!(
            write_draft(pages, Path::new("salida.png")),
            Err(DraftError::InvalidOutput(_))
        ));
    }
}
