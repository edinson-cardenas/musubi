//! Páginas JPEG.
//!
//! El decodificador de `image` usa el modo tolerante de `zune-jpeg`: rellena
//! de gris lo que falta de un archivo incompleto y no avisa. Por eso el archivo
//! se recorre antes entero, incluidos los datos comprimidos (`jpeg_scan`), y
//! solo se decodifica si está completo.

use std::io::Cursor;

use image::codecs::jpeg::JpegDecoder;
use image::metadata::Orientation;
use image::{ColorType, ImageDecoder};
use musubi_domain::PixelSize;
use musubi_domain::stages::ingest::{PageFailure, UnsupportedVariant};

use crate::color::{Channels, Icc, RowConverter};
use crate::exif::{self, Exif};
use crate::jpeg_scan::{Component, Frame, Scans, Tables, next_marker};
use crate::page::{Decoded, Limits, damaged};

const CENTIMETERS_PER_INCH: f64 = 2.54;

const EXIF_PREFIX: &[u8] = b"Exif\0\0";
const ICC_PREFIX: &[u8] = b"ICC_PROFILE\0";

pub(crate) fn decode(bytes: Vec<u8>, limits: &Limits) -> Result<Decoded, PageFailure> {
    let file = Inspected::parse(&bytes, limits, Container::File)?;

    // `JpegDecoder` copia el archivo: se le entrega el búfer para que solo
    // queden dos copias mientras lo lee.
    let decoder = JpegDecoder::new(Cursor::new(bytes)).map_err(|_| damaged())?;
    let expected = match file.channels {
        Channels::Gray => ColorType::L8,
        Channels::Rgb => ColorType::Rgb8,
    };
    if decoder.dimensions() != (file.size.width(), file.size.height())
        || decoder.color_type() != expected
    {
        return Err(damaged());
    }
    let mut data = vec![0; usize::try_from(decoder.total_bytes()).map_err(|_| damaged())?];
    decoder.read_image(&mut data).map_err(|_| damaged())?;

    let (mut converter, profile) = RowConverter::new(file.channels, false, file.icc);
    converter.convert_in_place(&mut data, file.size.width() as usize)?;
    Ok(Decoded {
        size: file.size,
        channels: file.channels,
        data,
        profile,
        gray_tolerance: converter.gray_tolerance(),
        dpi: file.dpi,
        orientation: file.orientation,
    })
}

/// Comprueba el JPEG de un PDF, que decodifica PDFium, y devuelve su tamaño
/// real: PDFium no usa el que declara el PDF.
///
/// PDFium rellena lo que falta de un archivo cortado. Uno aritmético, de 12
/// bits o sin pérdida lo deja en negro sin dar error, así que aquí tampoco se
/// admiten. CMYK sí.
pub(crate) fn check_embedded(mut file: Vec<u8>, limits: &Limits) -> Result<PixelSize, PageFailure> {
    // Como PDFium: ignora lo que haya antes de `SOI` y escribe `EOI` en los dos
    // últimos bytes. Si faltaba, se pierde lo que hubiera en ellos.
    let start = file
        .windows(2)
        .position(|pair| pair == [0xFF, SOI])
        .ok_or_else(damaged)?;
    if let Some(end) = file.last_chunk_mut() {
        *end = [0xFF, EOI];
    }
    Inspected::parse(&file[start..], limits, Container::Pdf).map(|file| file.size)
}

/// De dónde sale el archivo, que determina quién lo decodifica.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    File,
    Pdf,
}

/// Lo que se necesita de un archivo ya comprobado.
struct Inspected {
    size: PixelSize,
    channels: Channels,
    icc: Icc,
    dpi: [Option<[f64; 2]>; 2],
    orientation: Orientation,
}

impl Inspected {
    /// Recorre el archivo hasta `EOI` y comprueba que la imagen está completa.
    /// Lo que haya detrás se ignora: hay cámaras que añaden otras imágenes.
    fn parse(bytes: &[u8], limits: &Limits, container: Container) -> Result<Self, PageFailure> {
        let mut at = 2;
        let mut scans: Option<Scans> = None;
        let mut size = None;
        let mut jfif_dpi = None;
        let mut exif = None;
        let mut icc = IccChunks::default();
        let mut tables = Tables::default();

        loop {
            let marker;
            (marker, at) = next_marker(bytes, at).ok_or_else(damaged)?;
            if marker == EOI {
                break;
            }
            let body;
            (body, at) = segment(bytes, at).ok_or_else(damaged)?;
            match marker {
                // Todos los `SOF`: 0xC4, 0xC8 y 0xCC son otros segmentos.
                0xC0..=0xCF if !matches!(marker, DHT | 0xC8 | 0xCC) => {
                    if scans.is_some() {
                        return Err(damaged());
                    }
                    if body.get(1..3) == Some(&[0, 0]) && has_line_count(bytes, at) {
                        return Err(PageFailure::Unsupported(UnsupportedVariant::Format));
                    }
                    let frame = parse_frame(marker, body, container)?;
                    let frame_size = PixelSize::new(frame.width.into(), frame.height.into())
                        .map_err(|_| damaged())?;
                    limits.check_image(frame_size, frame.components.len())?;
                    size = Some((frame_size, frame.components.len()));
                    // `zune-jpeg` usa 32 bits si la imagen es secuencial.
                    let coefficient_bytes = match container {
                        Container::File if !frame.is_progressive => 4,
                        _ => 2,
                    };
                    scans = Some(Scans::new(frame, coefficient_bytes));
                }
                // Secuencia jerárquica: su cabecera es la de un fotograma.
                DHP => {
                    parse_frame(marker, body, container)?;
                    return Err(damaged());
                }
                DHT => tables.define_huffman(body)?,
                DRI => tables.define_restart_interval(body)?,
                SOS => {
                    let scans = scans.as_mut().ok_or_else(damaged)?;
                    at = scans.read(body, bytes, at, &tables, limits.coefficients)?;
                }
                APP0 => jfif_dpi = jfif_dpi.or_else(|| parse_jfif(body)),
                // En un PDF no se usan ni el EXIF ni el perfil del archivo.
                APP1 if container == Container::File
                    && exif.is_none()
                    && body.starts_with(EXIF_PREFIX) =>
                {
                    limits.check_exif(body)?;
                    exif = Some(exif::parse(body));
                }
                APP2 if container == Container::File => {
                    if let Some(chunk) = body.strip_prefix(ICC_PREFIX) {
                        icc.push(chunk);
                    }
                }
                _ => {}
            }
        }

        let (size, components) = size.ok_or_else(damaged)?;
        scans.ok_or_else(damaged)?.finish()?;
        let exif: Exif = exif.unwrap_or_default();
        Ok(Self {
            size,
            channels: if components == 1 {
                Channels::Gray
            } else {
                Channels::Rgb
            },
            icc: icc.assemble(limits.profile),
            dpi: [jfif_dpi, exif.dpi],
            orientation: exif.orientation,
        })
    }
}

const DHT: u8 = 0xC4;
const SOI: u8 = 0xD8;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;
const DRI: u8 = 0xDD;
const DNL: u8 = 0xDC;
const DHP: u8 = 0xDE;
const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;

/// Contenido de un segmento, sin su longitud, y posición siguiente.
fn segment(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let length = usize::from(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?));
    let end = at + length;
    Some((bytes.get(at + 2..end)?, end))
}

/// Indica si la primera pasada termina con el segmento `DNL`, que da la altura
/// de una imagen que declara 0. Es válido, pero no se admite.
fn has_line_count(bytes: &[u8], mut at: usize) -> bool {
    while let Some((marker, body_at)) = next_marker(bytes, at) {
        let Some((_, end)) = segment(bytes, body_at) else {
            return false;
        };
        at = end;
        if marker == SOS {
            // En los datos, `FF` solo precede a 0 y a los reinicios.
            return bytes[at..]
                .windows(2)
                .find(|pair| pair[0] == 0xFF && !matches!(pair[1], 0 | 0xD0..=0xD7 | 0xFF))
                .is_some_and(|pair| pair[1] == DNL);
        }
    }
    false
}

fn parse_frame(marker: u8, body: &[u8], container: Container) -> Result<Frame, PageFailure> {
    let &[precision, h0, h1, w0, w1, count, ref components @ ..] = body else {
        return Err(damaged());
    };
    let (components, rest) = components.as_chunks::<3>();
    if components.len() != usize::from(count) || !rest.is_empty() {
        return Err(damaged());
    }
    // Antes que el tipo de compresión, para dar el motivo más útil.
    if count == 4 && container == Container::File {
        return Err(PageFailure::Unsupported(UnsupportedVariant::Cmyk));
    }
    let components: Vec<_> = components
        .iter()
        .map(|&[id, sampling, _]| Component {
            id,
            horizontal: usize::from(sampling >> 4),
            vertical: usize::from(sampling & 0xF),
        })
        .collect();
    let has_valid_sampling = components.iter().all(|component| {
        (1..=4).contains(&component.horizontal) && (1..=4).contains(&component.vertical)
    });
    let has_repeated_ids = components.iter().enumerate().any(|(index, component)| {
        components[..index]
            .iter()
            .any(|other| other.id == component.id)
    });
    // Precisiones que admite cada proceso: línea base, sin pérdida y el resto.
    let has_valid_precision = match marker {
        0xC0 => precision == 8,
        0xC3 | 0xC7 | 0xCB | 0xCF | DHP => (2..=16).contains(&precision),
        _ => matches!(precision, 8 | 12),
    };
    let (width, height) = (u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1]));
    if !matches!(count, 1 | 3 | 4)
        || !has_valid_sampling
        || has_repeated_ids
        || !has_valid_precision
        || width == 0
        || height == 0
    {
        return Err(damaged());
    }
    // Línea base, secuencial extendido y progresivo, con Huffman y 8 bits. El
    // resto es válido, pero no lo decodifica ninguna dependencia.
    if !matches!(marker, 0xC0..=0xC2) || precision != 8 {
        return Err(PageFailure::Unsupported(UnsupportedVariant::Format));
    }
    Ok(Frame {
        width,
        height,
        is_progressive: marker == 0xC2,
        components,
    })
}

/// Resolución de una cabecera JFIF, si declara unidad.
fn parse_jfif(body: &[u8]) -> Option<[f64; 2]> {
    let &[_, _, unit, x0, x1, y0, y1, ..] = body.strip_prefix(b"JFIF\0")? else {
        return None;
    };
    let per_inch = match unit {
        1 => 1.0,
        2 => CENTIMETERS_PER_INCH,
        _ => return None,
    };
    Some([[x0, x1], [y0, y1]].map(|density| f64::from(u16::from_be_bytes(density)) * per_inch))
}

/// Partes de un perfil ICC repartido en segmentos `APP2`.
#[derive(Default)]
struct IccChunks<'a> {
    /// Número de parte, total declarado y datos.
    parts: Vec<(u8, u8, &'a [u8])>,
    is_malformed: bool,
}

impl<'a> IccChunks<'a> {
    fn push(&mut self, chunk: &'a [u8]) {
        match chunk {
            // El número de parte ocupa un byte.
            &[number, total, ref data @ ..] if self.parts.len() < 255 => {
                self.parts.push((number, total, data));
            }
            _ => self.is_malformed = true,
        }
    }

    fn assemble(mut self, limit: usize) -> Icc {
        if self.parts.is_empty() && !self.is_malformed {
            return Icc::Absent;
        }
        self.parts.sort_by_key(|&(number, _, _)| number);
        let is_complete = (1..=255)
            .zip(&self.parts)
            .all(|(expected, &(number, total, _))| {
                number == expected && usize::from(total) == self.parts.len()
            });
        let length: usize = self.parts.iter().map(|(_, _, data)| data.len()).sum();
        if self.is_malformed || !is_complete || length > limit {
            return Icc::Unusable;
        }
        let mut profile = Vec::with_capacity(length);
        for (_, _, data) in self.parts {
            profile.extend_from_slice(data);
        }
        Icc::Embedded(profile)
    }
}
