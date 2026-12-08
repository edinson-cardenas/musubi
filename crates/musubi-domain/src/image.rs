//! Búferes de imagen y máscara en memoria para los contratos de etapa.
//!
//! Son datos ya decodificados que el pipeline pasa entre etapas. Leer o
//! escribir archivos corresponde a los adaptadores y al almacén; estos tipos
//! no se persisten en SQLite (§4.2).

use std::fmt;

use crate::asset::MaskExtent;
use crate::geometry::{PixelPoint, PixelSize};

/// Formato de píxel con 8 bits por canal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Gray8,
    Rgb8,
    Rgba8,
}

impl PixelFormat {
    pub const fn channels(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }
}

/// Error de construcción de un búfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BufferError {
    #[error("el búfer tiene {actual} elementos y se esperaban {expected}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("las dimensiones del búfer exceden la memoria direccionable")]
    TooLarge,
    #[error("el recorte de la máscara sale de la página")]
    MaskOutsidePage,
}

fn expected_len(size: PixelSize, channels: usize) -> Result<usize, BufferError> {
    usize::try_from(size.pixel_count())
        .ok()
        .and_then(|pixels| pixels.checked_mul(channels))
        .ok_or(BufferError::TooLarge)
}

fn check_len(size: PixelSize, channels: usize, actual: usize) -> Result<(), BufferError> {
    let expected = expected_len(size, channels)?;
    if expected == actual {
        Ok(())
    } else {
        Err(BufferError::LengthMismatch { expected, actual })
    }
}

/// Imagen prestada, en filas de arriba abajo sin relleno. `Debug` muestra
/// solo tamaño y formato.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ImageView<'a> {
    size: PixelSize,
    format: PixelFormat,
    data: &'a [u8],
}

impl<'a> ImageView<'a> {
    pub fn new(size: PixelSize, format: PixelFormat, data: &'a [u8]) -> Result<Self, BufferError> {
        check_len(size, format.channels(), data.len())?;
        Ok(Self { size, format, data })
    }

    pub const fn size(&self) -> PixelSize {
        self.size
    }

    pub const fn format(&self) -> PixelFormat {
        self.format
    }

    pub const fn data(&self) -> &'a [u8] {
        self.data
    }
}

/// Imagen propia, en filas de arriba abajo sin relleno. `Debug` muestra solo
/// tamaño y formato.
#[derive(Clone, PartialEq, Eq)]
pub struct OwnedImage {
    size: PixelSize,
    format: PixelFormat,
    data: Vec<u8>,
}

impl OwnedImage {
    pub fn new(size: PixelSize, format: PixelFormat, data: Vec<u8>) -> Result<Self, BufferError> {
        check_len(size, format.channels(), data.len())?;
        Ok(Self { size, format, data })
    }

    pub const fn size(&self) -> PixelSize {
        self.size
    }

    pub const fn format(&self) -> PixelFormat {
        self.format
    }

    pub fn view(&self) -> ImageView<'_> {
        ImageView {
            size: self.size,
            format: self.format,
            data: &self.data,
        }
    }

    pub fn into_data(self) -> Vec<u8> {
        self.data
    }
}

/// Máscara binaria en memoria con su cobertura en la página. Guarda un
/// `bool` por píxel; el PNG de 1 bit es solo el formato en disco (§4.2).
/// `Debug` muestra cobertura y tamaño, no los píxeles.
#[derive(Clone, PartialEq, Eq)]
pub struct MaskBitmap {
    extent: MaskExtent,
    size: PixelSize,
    bits: Vec<bool>,
}

impl MaskBitmap {
    /// `page` es el tamaño de trabajo de la página a la que pertenece.
    pub fn new(extent: MaskExtent, page: PixelSize, bits: Vec<bool>) -> Result<Self, BufferError> {
        if !extent.fits_within(page) {
            return Err(BufferError::MaskOutsidePage);
        }
        let size = extent.pixel_size(page);
        check_len(size, 1, bits.len())?;
        Ok(Self { extent, size, bits })
    }

    pub const fn extent(&self) -> MaskExtent {
        self.extent
    }

    pub const fn size(&self) -> PixelSize {
        self.size
    }

    /// Valor en coordenadas de página; fuera de la máscara es `false`.
    pub fn is_set_at_page(&self, point: PixelPoint) -> bool {
        let (x0, y0) = match self.extent {
            MaskExtent::FullPage => (0, 0),
            MaskExtent::Crop(rect) => (rect.origin().x, rect.origin().y),
        };
        let (Some(x), Some(y)) = (point.x.checked_sub(x0), point.y.checked_sub(y0)) else {
            return false;
        };
        if x >= self.size.width() || y >= self.size.height() {
            return false;
        }
        self.bits[y as usize * self.size.width() as usize + x as usize]
    }

    pub fn count_set(&self) -> usize {
        self.bits.iter().filter(|bit| **bit).count()
    }

    pub fn bits(&self) -> &[bool] {
        &self.bits
    }
}

impl fmt::Debug for ImageView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageView")
            .field("size", &self.size)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for OwnedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedImage")
            .field("size", &self.size)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for MaskBitmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaskBitmap")
            .field("extent", &self.extent)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::PixelRect;

    fn size(width: u32, height: u32) -> PixelSize {
        PixelSize::new(width, height).unwrap()
    }

    #[test]
    fn image_length_must_match_size_and_format() {
        assert!(ImageView::new(size(2, 2), PixelFormat::Rgb8, &[0; 12]).is_ok());
        assert_eq!(
            OwnedImage::new(size(2, 2), PixelFormat::Rgba8, vec![0; 12]),
            Err(BufferError::LengthMismatch {
                expected: 16,
                actual: 12
            })
        );
    }

    #[test]
    fn debug_never_prints_pixels() {
        let image = OwnedImage::new(size(1, 1), PixelFormat::Rgb8, vec![171, 205, 239]).unwrap();
        let debug = format!("{image:?} {:?}", image.view());
        assert!(debug.contains("Rgb8"));
        assert!(!debug.contains("171") && !debug.contains("205"));
        let mask = MaskBitmap::new(MaskExtent::FullPage, size(1, 1), vec![true]).unwrap();
        assert!(!format!("{mask:?}").contains("true"));
    }

    #[test]
    fn crop_masks_use_page_coordinates() {
        let page = size(10, 10);
        let crop = PixelRect::new(PixelPoint { x: 4, y: 5 }, size(2, 1)).unwrap();
        let mask = MaskBitmap::new(MaskExtent::Crop(crop), page, vec![false, true]).unwrap();
        assert!(mask.is_set_at_page(PixelPoint { x: 5, y: 5 }));
        assert!(!mask.is_set_at_page(PixelPoint { x: 4, y: 5 }));
        assert!(!mask.is_set_at_page(PixelPoint { x: 0, y: 0 }));
        assert_eq!(mask.count_set(), 1);

        let outside = PixelRect::new(PixelPoint { x: 9, y: 0 }, size(2, 1)).unwrap();
        assert_eq!(
            MaskBitmap::new(MaskExtent::Crop(outside), page, vec![true; 2]),
            Err(BufferError::MaskOutsidePage)
        );
        assert!(MaskBitmap::new(MaskExtent::FullPage, page, vec![false; 100]).is_ok());
    }
}
