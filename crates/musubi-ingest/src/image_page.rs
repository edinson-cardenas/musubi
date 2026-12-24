use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageEncoder, ImageReader};

use musubi_domain::stages::ingest::DEFAULT_INGEST_DPI;
use musubi_domain::{PageDimensions, PhysicalSize, PixelSize, ResolutionOrigin};

use crate::{IngestError, PngPage};

const POINTS_PER_INCH: f64 = 72.0;

/// Lee JPG/JPEG/WEBP, aplica orientación y devuelve un PNG normalizado.
pub fn read_image_page(path: &Path) -> Result<PngPage, IngestError> {
    let bytes = std::fs::read(path).map_err(|source| IngestError::ReadPage {
        path: path.to_path_buf(),
        source,
    })?;
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("webp"))
        && is_animated_webp(&bytes)
    {
        return Err(IngestError::UnsupportedImage {
            path: path.to_path_buf(),
        });
    }
    if jpeg_is_cmyk(path, &bytes)? {
        return Err(IngestError::UnsupportedImage {
            path: path.to_path_buf(),
        });
    }

    let reader = ImageReader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .map_err(|source| IngestError::ImageDecode {
            path: path.to_path_buf(),
            source: image::ImageError::IoError(source),
        })?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|source| IngestError::ImageDecode {
            path: path.to_path_buf(),
            source,
        })?;
    let orientation = decoder
        .orientation()
        .map_err(|source| IngestError::ImageDecode {
            path: path.to_path_buf(),
            source,
        })?;
    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|source| IngestError::ImageDecode {
            path: path.to_path_buf(),
            source,
        })?;
    image.apply_orientation(orientation);

    let grayscale = matches!(
        image.color(),
        image::ColorType::L8
            | image::ColorType::La8
            | image::ColorType::L16
            | image::ColorType::La16
    );
    let (normalized, encoded_grayscale) = if grayscale {
        (image.to_luma8().into_raw(), true)
    } else {
        let rgba = image.to_rgba8();
        let mut pixels = rgba.into_raw();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel =
                    (((u32::from(*channel) * alpha + 255 * (255 - alpha)) + 127) / 255) as u8;
            }
            pixel[3] = 255;
        }
        (pixels, false)
    };
    let (width, height) = image.dimensions();
    let mut encoded = Vec::new();
    if encoded_grayscale {
        let encoder = PngEncoder::new(&mut encoded);
        encoder
            .write_image(&normalized, width, height, image::ExtendedColorType::L8)
            .map_err(|source| IngestError::ImageEncode {
                path: path.to_path_buf(),
                source,
            })?;
    } else {
        let encoder = PngEncoder::new(&mut encoded);
        encoder
            .write_image(&normalized, width, height, image::ExtendedColorType::Rgba8)
            .map_err(|source| IngestError::ImageEncode {
                path: path.to_path_buf(),
                source,
            })?;
    }

    let dpi = declared_jpeg_dpi(path, &bytes).unwrap_or(f64::from(DEFAULT_INGEST_DPI.get()));
    let physical = PhysicalSize::new(
        f64::from(width) as f32 * POINTS_PER_INCH as f32 / dpi as f32,
        f64::from(height) as f32 * POINTS_PER_INCH as f32 / dpi as f32,
    )
    .map_err(|_| IngestError::UnsupportedImage {
        path: path.to_path_buf(),
    })?;
    let resolution = if declared_jpeg_dpi(path, &bytes).is_some() {
        ResolutionOrigin::Declared
    } else {
        ResolutionOrigin::Assumed
    };
    Ok(PngPage {
        bytes: encoded,
        dimensions: PageDimensions::new(
            PixelSize::new(width, height).map_err(|_| IngestError::UnsupportedImage {
                path: path.to_path_buf(),
            })?,
            physical,
        ),
        resolution,
    })
}

fn is_animated_webp(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|window| window == *b"ANIM")
}

fn jpeg_is_cmyk(path: &Path, bytes: &[u8]) -> Result<bool, IngestError> {
    if !path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
    }) {
        return Ok(false);
    }
    let mut offset = 2;
    while offset + 9 < bytes.len() && bytes.get(offset) == Some(&0xFF) {
        let marker = match bytes.get(offset + 1).copied() {
            Some(marker) => marker,
            None => break,
        };
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let length = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
            if offset + length + 2 <= bytes.len() && bytes.get(offset + 9).copied().is_some() {
                return Ok(bytes[offset + 9] == 4);
            }
        }
        if matches!(marker, 0xD8 | 0xD9) {
            offset += 2;
            continue;
        }
        let length = u16::from_be_bytes([
            bytes.get(offset + 2).copied().unwrap_or(0),
            bytes.get(offset + 3).copied().unwrap_or(0),
        ]) as usize;
        if length < 2 {
            break;
        }
        offset += length + 2;
    }
    Ok(false)
}

fn declared_jpeg_dpi(path: &Path, bytes: &[u8]) -> Option<f64> {
    if !path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
    }) {
        return None;
    }
    let mut offset = 2;
    while offset + 18 < bytes.len() && bytes.get(offset) == Some(&0xFF) {
        let marker = bytes.get(offset + 1).copied()?;
        let length = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
        if marker == 0xE0 && length >= 14 && &bytes[offset + 4..offset + 9] == b"JFIF\0" {
            let units = bytes[offset + 11];
            let x = u16::from_be_bytes([bytes[offset + 12], bytes[offset + 13]]) as f64;
            let y = u16::from_be_bytes([bytes[offset + 14], bytes[offset + 15]]) as f64;
            return match units {
                1 if x == y => (20.0..=10_000.0).contains(&x).then_some(x),
                2 if x == y => (20.0..=10_000.0).contains(&(x * 2.54)).then_some(x * 2.54),
                _ => None,
            };
        }
        if length < 2 {
            break;
        }
        offset += length + 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn jpg_and_webp_are_normalized_to_png_pages() {
        let folder = tempfile::tempdir().unwrap();
        let image = RgbImage::from_pixel(3, 2, Rgb([10, 20, 30]));
        for (name, format) in [
            ("page.jpg", image::ImageFormat::Jpeg),
            ("page.webp", image::ImageFormat::WebP),
        ] {
            let path = folder.path().join(name);
            image.save_with_format(&path, format).unwrap();
            let page = read_image_page(&path).unwrap();
            assert_eq!(page.dimensions.work(), PixelSize::new(3, 2).unwrap());
            assert_eq!(
                &page.bytes[..8],
                &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
            );
        }
    }
}
