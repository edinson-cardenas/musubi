//! Lectura mínima de EXIF: orientación y resolución del primer directorio.

use image::metadata::Orientation;

const ORIENTATION: u16 = 0x0112;
const X_RESOLUTION: u16 = 0x011A;
const Y_RESOLUTION: u16 = 0x011B;
const RESOLUTION_UNIT: u16 = 0x0128;

const SHORT: u16 = 3;
const RATIONAL: u16 = 5;

const CENTIMETERS_PER_INCH: f64 = 2.54;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Exif {
    pub(crate) orientation: Orientation,
    /// Resolución por eje de la imagen guardada, antes de orientarla. No se ha
    /// comprobado que sea utilizable.
    pub(crate) dpi: Option<[f64; 2]>,
}

impl Default for Exif {
    fn default() -> Self {
        Self {
            orientation: Orientation::NoTransforms,
            dpi: None,
        }
    }
}

/// Lee un bloque TIFF, con o sin el prefijo `Exif\0\0`.
///
/// No falla ni reserva memoria: un bloque mal formado aporta los valores que
/// se puedan leer y el resto queda como si no estuviera.
pub(crate) fn parse(block: &[u8]) -> Exif {
    let block = block.strip_prefix(b"Exif\0\0").unwrap_or(block);
    let mut exif = Exif::default();
    let Some(tiff) = Tiff::new(block) else {
        return exif;
    };

    let (mut orientation, mut x, mut y, mut unit) = (None, None, None, None);
    for (tag, entry) in tiff.first_directory() {
        match tag {
            ORIENTATION => orientation = orientation.or(tiff.short(entry)),
            X_RESOLUTION => x = x.or(tiff.rational(entry)),
            Y_RESOLUTION => y = y.or(tiff.rational(entry)),
            RESOLUTION_UNIT => unit = unit.or(tiff.short(entry)),
            _ => {}
        }
    }

    if let Some(value) = orientation
        .and_then(|value| u8::try_from(value).ok())
        .and_then(Orientation::from_exif)
    {
        exif.orientation = value;
    }
    // EXIF establece la pulgada como unidad cuando no se indica.
    let per_inch = match unit.unwrap_or(2) {
        2 => Some(1.0),
        3 => Some(CENTIMETERS_PER_INCH),
        _ => None,
    };
    exif.dpi = x
        .zip(y)
        .zip(per_inch)
        .map(|((x, y), per_inch)| [x * per_inch, y * per_inch]);
    exif
}

#[derive(Clone, Copy)]
struct Tiff<'a> {
    block: &'a [u8],
    little_endian: bool,
}

/// Tipo, número de valores y campo de valor de una entrada.
#[derive(Clone, Copy)]
struct Entry {
    kind: u16,
    count: u32,
    value_at: usize,
}

impl<'a> Tiff<'a> {
    fn new(block: &'a [u8]) -> Option<Self> {
        let little_endian = match block.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        Some(Self {
            block,
            little_endian,
        })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = *self.block.get(at..)?.first_chunk()?;
        Some(if self.little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes = *self.block.get(at..)?.first_chunk()?;
        Some(if self.little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    fn offset(&self, at: usize) -> Option<usize> {
        usize::try_from(self.u32(at)?).ok()
    }

    /// Entradas del primer directorio, hasta la primera que no cabe.
    fn first_directory(self) -> impl Iterator<Item = (u16, Entry)> {
        let start = self.offset(4).unwrap_or(usize::MAX);
        let count = self.u16(start).unwrap_or(0);
        (0..usize::from(count)).map_while(move |index| {
            let at = start.checked_add(2 + index * 12)?;
            let entry = Entry {
                kind: self.u16(at + 2)?,
                count: self.u32(at + 4)?,
                value_at: at + 8,
            };
            Some((self.u16(at)?, entry))
        })
    }

    fn short(&self, entry: Entry) -> Option<u16> {
        (entry.kind == SHORT && entry.count == 1)
            .then(|| self.u16(entry.value_at))
            .flatten()
    }

    fn rational(&self, entry: Entry) -> Option<f64> {
        if entry.kind != RATIONAL || entry.count != 1 {
            return None;
        }
        let at = self.offset(entry.value_at)?;
        let numerator = self.u32(at)?;
        let denominator = self.u32(at.checked_add(4)?)?;
        (denominator != 0).then(|| f64::from(numerator) / f64::from(denominator))
    }
}
