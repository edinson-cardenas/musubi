//! Comprobación de que no faltan muestras en una imagen sin formato propio.
//!
//! PDFium rellena las que faltan con el valor 0 y no avisa. La API tampoco dice
//! cuántos bits tiene cada componente, así que no se sabe cuántos bytes hacen
//! falta. Si bastan para la mayor profundidad que se supone, se acepta. Si no,
//! se comparan con lo que muestra PDFium: solo se rechaza si el final es de un
//! solo color, como el relleno, y además los datos no corresponden a una imagen
//! completa de menor profundidad.
//!
//! La regla está pensada para no rechazar nunca una imagen completa. También se
//! acepta si falta menos de una fila: son unos píxeles de la última, y rechazar
//! la página bloquearía el capítulo. Hay dos excepciones:
//!
//! - Con Flate, el flujo tiene que terminar bien, con la suma final correcta. Si
//!   está cortado o dañado, lo que falta puede ser poco y el resto, erróneo. Con
//!   todos los bytes, en cambio, se acepta aunque la suma esté mal.
//! - Con `RunLengthDecode` PDFium no decodifica la imagen si falta un byte.
//!
//! Además, no se detecta que falten datos:
//!
//! - En una de 16 bits por componente con color o con perfil, si los que hay
//!   bastan para 8 bits.
//! - En una CMYK con perfil, si bastan para tres componentes.
//! - En otros espacios, como `DeviceN`, si bastan para una componente.
//! - En una que no cabe para compararla, si bastan para alguna profundidad.
//! - Con un predictor PNG, si falta como mucho un byte por fila, aunque el flujo
//!   esté dañado.

use musubi_domain::PixelSize;
use musubi_domain::stages::ingest::PageFailure;
use pdfium_render::prelude::{PdfBitmapFormat, PdfColorSpace, PdfPageImageObject};

use crate::color::Channels;
use crate::page::{Limits, damaged};
use crate::pdf::{embedded, filters};

pub(super) fn check_complete(
    image: &PdfPageImageObject<'_>,
    names: &[&str],
    size: PixelSize,
    limits: &Limits,
) -> Result<(), PageFailure> {
    let depths = possible_depths(image);
    let Some(&supposed) = depths.first() else {
        return Ok(());
    };
    // Puede faltar parte de la última fila.
    let mut is_lenient = true;

    // Deja la última etapa por quitar, que puede ser la más grande.
    let mut data = image.get_raw_image_data().map_err(|_| damaged())?;
    let last = match names.split_last() {
        Some((&last, previous)) => {
            for name in previous {
                if matches!(*name, "FlateDecode" | "Fl") {
                    is_lenient &= filters::inflate(&data, limits.image, |_| {}).1;
                }
                match filters::expand(name, &data, limits.image) {
                    Some(expanded) if expanded.len() < limits.image => data = expanded,
                    _ => return Ok(()),
                }
            }
            Some(last)
        }
        None => None,
    };
    let needed = Layout::new(size, supposed, false).bytes();
    // Casi todas lo usan: se cuentan los bytes sin guardarlos.
    if matches!(last, Some("FlateDecode" | "Fl")) {
        let (available, has_ended) = filters::inflate(&data, needed, |_| {});
        if available >= needed {
            return Ok(());
        }
        is_lenient &= has_ended;
    }
    let layout = |bits| Layout::new(size, bits, is_lenient);
    let enough = layout(supposed).enough();
    let candidates = match last {
        None => vec![data],
        // La API no dice cuál de las dos variantes es: se prueba la habitual y,
        // si no llega, también la otra.
        Some("LZWDecode" | "LZW") => {
            let usual = filters::lzw(&data, needed, 1);
            if usual.len() >= enough {
                return Ok(());
            }
            vec![usual, filters::lzw(&data, needed, 0)]
        }
        Some(name) => match filters::expand(name, &data, needed) {
            Some(expanded) => vec![expanded],
            // CCITT y JBIG2: no se comprueban.
            None => return Ok(()),
        },
    };
    let available = candidates.iter().map(Vec::len).max().unwrap_or(0);
    if available >= enough {
        return Ok(());
    }
    if available == 0 {
        return Err(damaged());
    }

    // Desde aquí, o faltan datos o tiene menos de 8 bits por componente. Las
    // profundidades van de mayor a menor: primero, las que no se completan.
    let incomplete = depths.partition_point(|&bits| layout(bits).enough() > available);
    let (incomplete, complete) = depths.split_at(incomplete);
    if limits.check_image(size, Channels::Rgb.count()).is_err() {
        // No cabe para compararla: solo es seguro si no se completa ninguna.
        return if complete.is_empty() {
            Err(damaged())
        } else {
            Ok(())
        };
    }
    let bitmap = image.get_raw_bitmap().map_err(|_| damaged())?;
    if !embedded::has_size(&bitmap, size) {
        // No se ha podido decodificar, que se comprueba después.
        return Ok(());
    }
    let samples = match bitmap.format() {
        Ok(PdfBitmapFormat::Gray) => 1,
        Ok(PdfBitmapFormat::BGR) => 3,
        _ => 4,
    };
    let pixels = bitmap.as_raw_bytes();
    drop(bitmap);
    let shown = Shown {
        stride: pixels.len() / size.height() as usize,
        pixels: &pixels,
        samples,
        width: size.width() as usize,
    };
    let filled = incomplete
        .last()
        .map_or(0, |&bits| available.div_ceil(layout(bits).row));
    if !shown.is_uniform_from(filled) {
        return Ok(());
    }
    let is_complete = complete.iter().any(|&bits| {
        let layout = layout(bits);
        candidates.iter().any(|data| layout.shows(data, &shown))
    });
    if is_complete { Ok(()) } else { Err(damaged()) }
}

/// Bits por píxel que puede tener la imagen, de mayor a menor. Con color no pasa
/// de 8 por componente. PDFium informa de 1, de 8 si son entre 2 y 8, y
/// de 24 si son más, o de 32 si hay un color transparente.
fn possible_depths(image: &PdfPageImageObject<'_>) -> &'static [usize] {
    use PdfColorSpace as Space;

    let (Ok(reported), Ok(space)) = (image.bits_per_pixel(), image.color_space()) else {
        return &[];
    };
    let components = match space {
        Space::DeviceGray | Space::CalibratedCIEGray | Space::Indexed | Space::Separation => 1,
        Space::DeviceRGB | Space::CalibratedCIERGB | Space::CalibratedCIELab => 3,
        Space::DeviceCMYK => 4,
        // Un perfil puede ser de una, de tres o de cuatro.
        Space::CalibratedICCProfile => 0,
        // Solo se sabe el mínimo.
        _ => {
            return match reported {
                1 | 32 => &[1],
                8 => &[2],
                24 => &[9],
                _ => &[],
            };
        }
    };
    match (reported, components) {
        (1, _) => &[1],
        (8, 1) => &[8, 4, 2],
        (8, 3) => &[6, 3],
        (8, 4) => &[8, 4],
        (8, _) => &[8, 6, 4, 3, 2],
        (24, 1) => &[16],
        (24, 3) => &[24, 12],
        (24, 4) => &[32, 16],
        (24, _) => &[24, 16, 12],
        (32, 1) => &[16, 8, 4, 2, 1],
        (32, 3) => &[24, 12, 6, 3],
        (32, 4) => &[32, 16, 8, 4],
        (32, _) => &[24, 16, 12, 8, 6, 4, 3, 2, 1],
        _ => &[],
    }
}

/// Imagen tal como la decodifica PDFium.
struct Shown<'a> {
    pixels: &'a [u8],
    /// Bytes de cada fila, completada a un múltiplo de 4.
    stride: usize,
    samples: usize,
    width: usize,
}

impl<'a> Shown<'a> {
    fn rows(&self) -> impl Iterator<Item = std::slice::ChunksExact<'a, u8>> {
        let (row, samples) = (self.width * self.samples, self.samples);
        self.pixels
            .chunks_exact(self.stride)
            .map(move |padded| padded[..row].chunks_exact(samples))
    }

    /// Desde la fila `first`, todos los píxeles son iguales. La que está a
    /// medias no cuenta: PDFium puede completarla con otro color.
    fn is_uniform_from(&self, first: usize) -> bool {
        let mut pixels = self.rows().skip(first).flatten();
        let color = pixels.next();
        pixels.all(|pixel| Some(pixel) == color)
    }
}

/// Disposición de las muestras, con las filas completadas a un byte.
struct Layout {
    bits: usize,
    width: usize,
    height: usize,
    row: usize,
    /// Puede faltar parte de la última fila.
    is_lenient: bool,
}

impl Layout {
    fn new(size: PixelSize, bits: usize, is_lenient: bool) -> Self {
        let (width, height) = (size.width() as usize, size.height() as usize);
        Self {
            bits,
            width,
            height,
            row: width.saturating_mul(bits).div_ceil(8),
            is_lenient,
        }
    }

    fn bytes(&self) -> usize {
        self.row.saturating_mul(self.height)
    }

    /// Bytes con los que se da por completa.
    fn enough(&self) -> usize {
        if self.is_lenient {
            self.bytes() - self.row + 1
        } else {
            self.bytes()
        }
    }

    /// Los datos son una imagen completa y es la que se muestra, con cualquier
    /// predictor.
    fn shows(&self, data: &[u8], shown: &Shown<'_>) -> bool {
        data.len() >= self.enough()
            && (self.matches(data, shown)
                || self.matches(&self.without_tiff_bits(data), shown)
                || self.matches(&self.without_tiff_words(data), shown)
                // Sin píxeles de un byte, PDFium suma cada uno consigo mismo.
                || (0..=4).any(|unit| self.matches(&self.without_tiff(data, unit), shown))
                || (1..=4).any(|unit| self.matches(&self.without_png(data, unit), shown)))
    }

    /// Hay datos para las filas y a cada valor le corresponde siempre el mismo
    /// color. Con otra profundidad se leerían valores que no lo cumplen.
    fn matches(&self, data: &[u8], shown: &Shown<'_>) -> bool {
        if data.len() / self.row + usize::from(self.is_lenient) < self.height {
            return false;
        }
        let mut colors: Vec<Option<&[u8]>> = vec![None; 1 << self.bits];
        data.chunks_exact(self.row)
            .zip(shown.rows())
            .all(|(row, pixels)| {
                pixels.enumerate().all(|(column, color)| {
                    let at = column * self.bits;
                    let byte = |index: usize| u32::from(*row.get(index).unwrap_or(&0));
                    let bytes = byte(at / 8) << 16 | byte(at / 8 + 1) << 8 | byte(at / 8 + 2);
                    let value = bytes >> (24 - at % 8 - self.bits) & ((1 << self.bits) - 1);
                    *colors[value as usize].get_or_insert(color) == color
                })
            })
    }

    /// Deshace un predictor TIFF: cada byte se suma al de `unit` posiciones
    /// antes.
    fn without_tiff(&self, data: &[u8], unit: usize) -> Vec<u8> {
        let mut rows = self.rows(data);
        for row in rows.chunks_exact_mut(self.row) {
            for column in unit..self.row {
                row[column] = row[column].wrapping_add(row[column - unit]);
            }
        }
        rows
    }

    /// Lo mismo con 1 bit por componente, que PDFium suma de uno en uno.
    fn without_tiff_bits(&self, data: &[u8]) -> Vec<u8> {
        let mut rows = self.rows(data);
        for row in rows.chunks_exact_mut(self.row) {
            let mut previous = 0;
            for at in 0..self.width * self.bits {
                let shift = 7 - at % 8;
                row[at / 8] ^= previous << shift;
                previous = row[at / 8] >> shift & 1;
            }
        }
        rows
    }

    /// Lo mismo con una componente de 16 bits, que se suma con acarreo.
    fn without_tiff_words(&self, data: &[u8]) -> Vec<u8> {
        let mut rows = self.rows(data);
        for row in rows.chunks_exact_mut(self.row) {
            let mut previous = 0_u16;
            for word in row.as_chunks_mut::<2>().0 {
                previous = previous.wrapping_add(u16::from_be_bytes(*word));
                *word = previous.to_be_bytes();
            }
        }
        rows
    }

    /// Los datos que hay, sin pasar de la última fila.
    fn rows(&self, data: &[u8]) -> Vec<u8> {
        data[..data.len().min(self.bytes())].to_vec()
    }

    /// Deshace un predictor PNG, que añade a cada fila un byte con su tipo. Si
    /// faltan datos, se queda en la última fila entera.
    fn without_png(&self, data: &[u8], unit: usize) -> Vec<u8> {
        let mut rows: Vec<u8> = Vec::with_capacity(self.bytes());
        for encoded in data.chunks_exact(self.row + 1).take(self.height) {
            let above = rows.len().checked_sub(self.row);
            let start = rows.len();
            for (column, &byte) in encoded[1..].iter().enumerate() {
                let before = column.checked_sub(unit);
                let left = before.map_or(0, |before| rows[start + before]);
                let up = above.map_or(0, |above| rows[above + column]);
                let corner = above
                    .zip(before)
                    .map_or(0, |(above, before)| rows[above + before]);
                rows.push(byte.wrapping_add(match encoded[0] {
                    1 => left,
                    2 => up,
                    3 => left.midpoint(up),
                    4 => paeth(left, up, corner),
                    // PDFium tampoco cambia las de tipo desconocido.
                    _ => 0,
                }));
            }
        }
        rows
    }
}

/// El vecino más cercano a `left + up - corner`.
fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let estimate = i16::from(left) + i16::from(up) - i16::from(corner);
    [left, up, corner]
        .into_iter()
        .min_by_key(|&value| (estimate - i16::from(value)).abs())
        .unwrap_or(left)
}
