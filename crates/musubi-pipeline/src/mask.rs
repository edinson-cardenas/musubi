//! Máscaras en PNG.
//!
//! * Las del proyecto, de 1 bit, que escriben las etapas ([`encode_mask`]) y leen
//!   las siguientes ([`decode_mask`]).
//! * Las del corpus de anotaciones (`docs/anotacion.md`), que se pintan con otro
//!   programa y se guardan en gris de 8 bits, del tamaño de la página. Pueden
//!   venir de otra persona.

use std::fmt;
use std::io::Cursor;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::{MaskBitmap, MaskExtent, PixelSize};
use png::{
    BitDepth, ColorType, Compression, Decoder, Encoder, EncodingError, Filter, Limits,
    Transformations,
};

const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;

/// Tamaño máximo del PNG de una máscara del proyecto: el doble de lo que ocupa la
/// mayor sin comprimir, por el byte de filtro que lleva cada fila.
pub(crate) const MAX_MASK_BYTES: u64 = 2 * MAX_DECODED_BYTES / 8 + 1024 * 1024;

/// PNG en gris de 1 bit con los píxeles de una máscara, del tamaño de su
/// cobertura: blanco es dentro y negro, fuera (§4.2). La misma máscara da
/// siempre los mismos bytes con la misma versión de las dependencias.
pub(crate) fn encode_mask(mask: &MaskBitmap) -> Result<Vec<u8>, AdapterFailure> {
    let size = mask.size();
    let packed: Vec<u8> = mask
        .bits()
        .chunks_exact(size.width() as usize)
        .flat_map(|row| row.chunks(8))
        .map(|bits| {
            // El primer píxel va en el bit más alto. El relleno queda a cero.
            (0..8).zip(bits).fold(0, |byte, (index, set)| {
                byte | (u8::from(*set) << (7 - index))
            })
        })
        .collect();
    let write = || -> Result<Vec<u8>, EncodingError> {
        let mut png = Vec::new();
        let mut encoder = Encoder::new(&mut png, size.width(), size.height());
        encoder.set_color(ColorType::Grayscale);
        encoder.set_depth(BitDepth::One);
        encoder.set_compression(Compression::Balanced);
        // Los filtros no ayudan con menos de un byte por píxel.
        encoder.set_filter(Filter::NoFilter);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&packed)?;
        writer.finish()?;
        Ok(png)
    };
    write().map_err(|_| AdapterFailure::Other)
}

/// Lee una máscara de [`encode_mask`] con esa cobertura. El proyecto puede venir
/// de otra persona: formato y tamaño se comprueban antes de reservar memoria.
/// `None` si no es una máscara de una página de ese tamaño o está dañada.
pub(crate) fn decode_mask(bytes: &[u8], extent: MaskExtent, page: PixelSize) -> Option<MaskBitmap> {
    if !extent.fits_within(page) {
        return None;
    }
    let size = extent.pixel_size(page);
    let mut decoder = Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(Transformations::IDENTITY);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let is_mask = info.color_type == ColorType::Grayscale
        && info.bit_depth == BitDepth::One
        && info.trns.is_none()
        && info.animation_control.is_none()
        && (info.width, info.height) == (size.width(), size.height());
    if !is_mask || size.pixel_count() > MAX_DECODED_BYTES {
        return None;
    }
    let mut packed = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut packed).ok()?;
    // Un archivo cortado después de los píxeles también está dañado.
    reader.finish().ok()?;
    let width = size.width() as usize;
    let mut bits = Vec::with_capacity(width * size.height() as usize);
    for row in packed.chunks_exact(width.div_ceil(8)) {
        bits.extend((0..width).map(|x| row[x / 8] & (0x80 >> (x % 8)) != 0));
    }
    MaskBitmap::new(extent, page, bits).ok()
}

/// Medidas de una máscara de texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaskStats {
    pub width: u32,
    pub height: u32,
    /// Píxeles de texto. Puede no haber ninguno.
    pub foreground_pixels: u64,
}

/// Por qué no se puede usar una máscara.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MaskError {
    #[error("no es un PNG o está dañado")]
    NotPng,
    #[error("es un PNG animado")]
    Animated,
    #[error("no es un PNG en escala de grises de 8 bits sin transparencia")]
    InvalidFormat,
    #[error("mide {actual_width}×{actual_height} y la página {expected_width}×{expected_height}")]
    WrongSize {
        expected_width: u32,
        expected_height: u32,
        actual_width: u32,
        actual_height: u32,
    },
    #[error("es demasiado grande")]
    TooLarge,
    #[error("el píxel ({x}, {y}) vale {value}, y solo se admiten 0 y 255")]
    InvalidPixel { x: u32, y: u32, value: u8 },
}

/// Comprueba una máscara de texto: `255` es texto y `0`, lo demás.
pub fn validate_mask_png(bytes: &[u8], expected: PixelSize) -> Result<MaskStats, MaskError> {
    let mask = TextMask::read(bytes, expected)?;
    Ok(MaskStats {
        width: expected.width(),
        height: expected.height(),
        foreground_pixels: mask.pixels.iter().filter(|value| **value != 0).count() as u64,
    })
}

/// Máscara de texto ya comprobada, como en [`validate_mask_png`].
#[derive(Clone, PartialEq, Eq)]
pub struct TextMask {
    size: PixelSize,
    pixels: Vec<u8>,
}

impl TextMask {
    pub fn read(bytes: &[u8], expected: PixelSize) -> Result<Self, MaskError> {
        let pixels = decode(bytes, expected)?;
        for (row, y) in pixels.chunks_exact(expected.width() as usize).zip(0..) {
            for (&value, x) in row.iter().zip(0..) {
                if !matches!(value, 0 | 255) {
                    return Err(MaskError::InvalidPixel { x, y, value });
                }
            }
        }
        Ok(Self {
            size: expected,
            pixels,
        })
    }

    /// Hay texto en ese píxel. Fuera de la página, no.
    pub fn is_set(&self, x: u32, y: u32) -> bool {
        index(self.size, x, y).is_some_and(|index| self.pixels[index] != 0)
    }
}

fn index(size: PixelSize, x: u32, y: u32) -> Option<usize> {
    let is_inside = x < size.width() && y < size.height();
    is_inside.then(|| y as usize * size.width() as usize + x as usize)
}

/// Máscara de globos: cada uno relleno con un gris distinto, y `0` fuera.
#[derive(Clone, PartialEq, Eq)]
pub struct BalloonMask {
    size: PixelSize,
    pixels: Vec<u8>,
}

impl BalloonMask {
    pub fn read(bytes: &[u8], expected: PixelSize) -> Result<Self, MaskError> {
        Ok(Self {
            size: expected,
            pixels: decode(bytes, expected)?,
        })
    }

    /// Valor que más ocupa en una caja, también si es el `0`. Se mira en una
    /// cuadrícula de puntos, así que cuesta lo mismo con cualquier tamaño.
    pub fn main_value(&self, x: f32, y: f32, width: f32, height: f32) -> u8 {
        const STEPS: u8 = 32;
        let at = |start: f32, length: f32, step: u8| {
            start + length * (f32::from(step) + 0.5) / f32::from(STEPS)
        };
        let mut found = [0_u16; 256];
        for row in 0..STEPS {
            for column in 0..STEPS {
                let value = self.value_at(at(x, width, column), at(y, height, row));
                found[usize::from(value)] += 1;
            }
        }
        (0..=u8::MAX)
            .max_by_key(|value| found[usize::from(*value)])
            .unwrap_or_default()
    }

    /// Gris de un píxel. Fuera de la página, `0`.
    pub fn value(&self, x: u32, y: u32) -> u8 {
        index(self.size, x, y).map_or(0, |index| self.pixels[index])
    }

    /// Píxeles de cada gris.
    pub fn areas(&self) -> [u64; 256] {
        let mut areas = [0; 256];
        for &value in &self.pixels {
            areas[usize::from(value)] += 1;
        }
        areas
    }

    /// Valor en un punto. Fuera de la página, el del borde más cercano.
    fn value_at(&self, x: f32, y: f32) -> u8 {
        // La conversión a entero satura.
        let column = (x as u32).min(self.size.width() - 1) as usize;
        let row = (y as u32).min(self.size.height() - 1) as usize;
        self.pixels[row * self.size.width() as usize + column]
    }

    /// Grises que aparecen, sin el `0`.
    pub fn values(&self) -> impl Iterator<Item = u8> {
        let mut present = [false; 256];
        for &value in &self.pixels {
            present[usize::from(value)] = true;
        }
        (1..=u8::MAX).filter(move |value| present[usize::from(*value)])
    }
}

// Los píxeles dibujan el texto de una página, que es privado (§8).
impl fmt::Debug for TextMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextMask")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for BalloonMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BalloonMask")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Un byte por píxel. Formato y tamaño se comprueban antes de reservar memoria.
fn decode(bytes: &[u8], expected: PixelSize) -> Result<Vec<u8>, MaskError> {
    let limit = usize::try_from(MAX_DECODED_BYTES).unwrap_or(usize::MAX);
    let decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: limit });
    let mut reader = decoder.read_info().map_err(|_| MaskError::NotPng)?;
    let info = reader.info();
    if info.animation_control().is_some() {
        return Err(MaskError::Animated);
    }
    if info.color_type != ColorType::Grayscale || info.bit_depth != BitDepth::Eight {
        return Err(MaskError::InvalidFormat);
    }
    let (width, height) = (info.width, info.height);
    if (width, height) != (expected.width(), expected.height()) {
        return Err(MaskError::WrongSize {
            expected_width: expected.width(),
            expected_height: expected.height(),
            actual_width: width,
            actual_height: height,
        });
    }
    let length = u64::from(width) * u64::from(height);
    if length > MAX_DECODED_BYTES {
        return Err(MaskError::TooLarge);
    }
    let length = usize::try_from(length).map_err(|_| MaskError::TooLarge)?;
    if reader.output_buffer_size() != Some(length) {
        return Err(MaskError::InvalidFormat);
    }
    let mut pixels = vec![0; length];
    reader
        .next_frame(&mut pixels)
        .map_err(|_| MaskError::NotPng)?;
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use musubi_domain::{PixelPoint, PixelRect};

    use super::*;

    /// Otro decodificador lee la misma máscara, con anchos que llenan o no el
    /// último byte de la fila.
    #[test]
    fn a_mask_is_written_as_one_bit_per_pixel() {
        let page = PixelSize::new(40, 30).unwrap();
        for (width, height) in [(1, 1), (7, 3), (8, 2), (9, 5), (17, 30), (40, 30)] {
            let size = PixelSize::new(width, height).unwrap();
            let extent = if size == page {
                MaskExtent::FullPage
            } else {
                MaskExtent::Crop(PixelRect::new(PixelPoint { x: 0, y: 0 }, size).unwrap())
            };
            let bits: Vec<bool> = (0..width * height)
                .map(|index| (index * index + index / 3) % 5 < 2)
                .collect();
            let mask = MaskBitmap::new(extent, page, bits.clone()).unwrap();
            let png = encode_mask(&mask).unwrap();
            assert_eq!(png, encode_mask(&mask).unwrap());
            // Profundidad de bits y color de la cabecera.
            assert_eq!(png[24..26], [1, 0]);
            let read = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .unwrap()
                .into_luma8();
            assert_eq!(read.dimensions(), (width, height));
            let read: Vec<bool> = read.into_raw().iter().map(|value| *value == 255).collect();
            assert_eq!(read, bits, "{width}x{height}");
            assert_eq!(decode_mask(&png, extent, page), Some(mask));
        }
    }

    #[test]
    fn only_a_complete_one_bit_png_of_that_size_is_read() {
        let page = PixelSize::new(40, 30).unwrap();
        let full = MaskExtent::FullPage;
        let mask = MaskBitmap::new(full, page, vec![true; 1200]).unwrap();
        let png = encode_mask(&mask).unwrap();
        assert!(decode_mask(&png, full, page).is_some());

        let other = PixelSize::new(41, 30).unwrap();
        assert_eq!(decode_mask(&png, full, other), None);
        let outside = PixelRect::new(PixelPoint { x: 1, y: 0 }, page).unwrap();
        assert_eq!(decode_mask(&png, MaskExtent::Crop(outside), page), None);
        for length in [0, 20, png.len() / 2, png.len() - 12, png.len() - 1] {
            assert_eq!(decode_mask(&png[..length], full, page), None, "{length}");
        }
        let mut gray = Cursor::new(Vec::new());
        image::GrayImage::new(40, 30)
            .write_to(&mut gray, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(decode_mask(&gray.into_inner(), full, page), None);
    }
}
