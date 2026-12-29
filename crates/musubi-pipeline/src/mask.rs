//! Máscaras del corpus de anotaciones (`docs/anotacion.md`).
//!
//! Se pintan con otro programa y se guardan como PNG en gris de 8 bits, del
//! tamaño de la página. Pueden venir de otra persona.

use std::io::Cursor;

use musubi_domain::PixelSize;
use png::{BitDepth, ColorType, Decoder, Limits};

const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;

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
    let pixels = decode(bytes, expected)?;
    let mut foreground_pixels = 0;
    for (row, y) in pixels.chunks_exact(expected.width() as usize).zip(0..) {
        for (&value, x) in row.iter().zip(0..) {
            match value {
                0 => {}
                255 => foreground_pixels += 1,
                _ => return Err(MaskError::InvalidPixel { x, y, value }),
            }
        }
    }
    Ok(MaskStats {
        width: expected.width(),
        height: expected.height(),
        foreground_pixels,
    })
}

/// Máscara de globos: cada uno relleno con un gris distinto, y `0` fuera.
#[derive(Debug, Clone, PartialEq, Eq)]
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
