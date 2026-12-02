//! Temporary PDF exporter for the S0.3 draft pipeline.

use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use lopdf::content::{Content, Operation};
use lopdf::{Document, Encoding, Object, ObjectId, Stream, StringFormat, dictionary};
use tempfile::NamedTempFile;
use thiserror::Error;

const DRAFT_MARK: &str = "BORRADOR";
const POINTS_PER_PIXEL: f32 = 72.0 / 150.0;
const MAX_PAGE_BYTES: usize = 128 * 1024 * 1024;
const MAX_DOCUMENT_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const MAX_PAGE_SIDE_PT: f32 = 14_400.0;
const LABEL_FONT_SIZE: f32 = 10.0;

#[derive(Debug)]
pub struct DraftPage {
    pub image_path: PathBuf,
    pub labels: Vec<DraftLabel>,
}

#[derive(Debug)]
pub struct DraftLabel {
    pub text: String,
    /// Horizontal offset in source pixels from the left of the page.
    pub x: f32,
    /// Vertical offset in source pixels from the top of the page.
    pub y: f32,
}

#[derive(Debug, Error)]
pub enum DraftError {
    #[error("el borrador requiere al menos una página")]
    EmptyDraft,
    #[error("se esperaba una ruta de salida para un PDF: {0}")]
    InvalidOutput(PathBuf),
    #[error("no se pudo leer el PNG {path}: {source}")]
    ReadImage {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("no se pudo decodificar el PNG {path}: {source}")]
    DecodeImage {
        path: PathBuf,
        source: png::DecodingError,
    },
    #[error("el PNG supera el tamaño admitido para una página del borrador: {0}")]
    PageTooLarge(PathBuf),
    #[error("el tipo de color del PNG convertido no es compatible: {0}")]
    UnsupportedImage(PathBuf),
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
/// The provisional exporter uses the standard PDF Helvetica fonts with
/// WinAnsi encoding. Every page is marked visibly as a draft.
pub fn write_draft(pages: &[DraftPage], output: &Path) -> Result<PathBuf, DraftError> {
    if pages.is_empty() {
        return Err(DraftError::EmptyDraft);
    }
    let output = draft_output_path(output)?;
    let mut doc = Document::with_version("1.5");
    let parent_id = doc.new_object_id();
    let label_font_id = add_font(&mut doc, "Helvetica");
    let badge_font_id = add_font(&mut doc, "Helvetica-Bold");
    let mut page_ids = Vec::new();
    let mut remaining_image_bytes = MAX_DOCUMENT_IMAGE_BYTES;

    for (page_number, page) in pages.iter().enumerate() {
        let image = read_image(&page.image_path, remaining_image_bytes)?;
        remaining_image_bytes -= image.decoded_bytes;
        let width = image.width as f32 * POINTS_PER_PIXEL;
        let height = image.height as f32 * POINTS_PER_PIXEL;
        let content = page_content(page, page_number + 1, width, height)?;
        let mut image_stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => i64::from(image.width),
                "Height" => i64::from(image.height),
                "ColorSpace" => image.color_space,
                "BitsPerComponent" => 8,
            },
            image.pixels,
        );
        image_stream.compress()?;
        let image_id = doc.add_object(image_stream);
        let contents_id = doc.add_object(Stream::new(dictionary! {}, content));
        page_ids.push(doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => parent_id,
            "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "PageImage" => image_id },
                "Font" => dictionary! { "Label" => label_font_id, "Badge" => badge_font_id },
            },
            "Contents" => contents_id,
        }));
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
    save_pdf(&mut doc, &output)?;
    Ok(output)
}

fn draft_output_path(output: &Path) -> Result<PathBuf, DraftError> {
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
    let mut temporary = NamedTempFile::new_in(parent).map_err(save_error)?;
    {
        let mut writer = BufWriter::new(temporary.as_file_mut());
        doc.save_to(&mut writer).map_err(save_error)?;
        writer.flush().map_err(save_error)?;
    }
    temporary.as_file().sync_all().map_err(save_error)?;
    temporary
        .persist(output)
        .map_err(|error| save_error(error.error))?;
    Ok(())
}

struct PageImage {
    width: u32,
    height: u32,
    decoded_bytes: usize,
    color_space: &'static str,
    pixels: Vec<u8>,
}

fn read_image(path: &Path, remaining_image_bytes: usize) -> Result<PageImage, DraftError> {
    let file = File::open(path).map_err(|source| DraftError::ReadImage {
        path: path.to_owned(),
        source,
    })?;
    let decode_error = |source| DraftError::DecodeImage {
        path: path.to_owned(),
        source,
    };
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(decode_error)?;
    let byte_count = reader
        .output_buffer_size()
        .filter(|&size| size <= MAX_PAGE_BYTES)
        .ok_or_else(|| DraftError::PageTooLarge(path.to_owned()))?;
    let max_side_pixels = (MAX_PAGE_SIDE_PT / POINTS_PER_PIXEL) as u32;
    if reader.info().width > max_side_pixels || reader.info().height > max_side_pixels {
        return Err(DraftError::PageTooLarge(path.to_owned()));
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
        png::ColorType::Indexed => return Err(DraftError::UnsupportedImage(path.to_owned())),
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
    page: &DraftPage,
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
    for (index, label) in page.labels.iter().enumerate() {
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
    use super::*;

    #[test]
    fn extracts_spanish_labels_and_preserves_draft_on_export_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let image_path = directory.path().join("art.png");
        let mut encoder = png::Encoder::new(File::create(&image_path)?, 300, 150);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()?
            .write_image_data(&vec![128; 300 * 150 * 4])?;
        assert!(matches!(
            read_image(&image_path, 100),
            Err(DraftError::DocumentTooLarge)
        ));

        let label = "¡Qué alegría, señor!";
        let page = DraftPage {
            image_path,
            labels: vec![DraftLabel {
                text: label.into(),
                x: 20.0,
                y: 70.0,
            }],
        };
        let requested = directory.path().join("capítulo.pdf");
        let marked = write_draft(std::slice::from_ref(&page), &requested)?;
        let original = std::fs::read(&marked)?;
        let pdf = Document::load_mem(&original)?;
        assert!(pdf.extract_text(&[1])?.contains(label));

        let invalid_path = directory.path().join("invalid.png");
        std::fs::write(&invalid_path, b"invalid PNG")?;
        let invalid_page = DraftPage {
            image_path: invalid_path,
            labels: vec![],
        };
        assert!(matches!(
            write_draft(&[page, invalid_page], &requested),
            Err(DraftError::DecodeImage { .. })
        ));
        assert_eq!(std::fs::read(marked)?, original);
        Ok(())
    }
}
