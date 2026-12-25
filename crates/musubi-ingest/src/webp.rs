//! Páginas WEBP.
//!
//! `image-webp` no contrasta la longitud del contenedor con la del archivo y
//! reserva la imagen según las dimensiones del flujo VP8 antes de compararlas
//! con las del lienzo. Tampoco limita los códigos de una imagen sin pérdida
//! (`vp8l`) ni las copias que hace de los datos de una con pérdida. Todo eso se
//! comprueba aquí. Los datos de imagen que se acaban antes de tiempo sí los
//! rechaza el decodificador.

use std::io::Cursor;

use image::codecs::webp::WebPDecoder;
use image::{ColorType, ImageDecoder};
use musubi_domain::PixelSize;
use musubi_domain::stages::ingest::{PageFailure, UnsupportedVariant};

use crate::color::{Channels, Icc, RowConverter};
use crate::exif::{self, Exif};
use crate::page::{Decoded, Limits, damaged};
use crate::vp8l;

const CHUNK_HEADER_BYTES: usize = 8;
const LOSSLESS_HEADER_BYTES: usize = 5;
const FLAG_ANIMATION: u8 = 0b10;
const FLAG_ALPHA: u8 = 0b1_0000;

pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Decoded, PageFailure> {
    let file = Container::parse(bytes)?;
    let samples = 3 + usize::from(file.has_alpha);
    limits.check_image(file.size, samples)?;
    if let Some(length) = file.lossy_bytes {
        // Conviven el archivo, la imagen, sus planos YUV (byte y medio por
        // píxel) y los datos: un búfer que crece hasta el doble y dos copias.
        let pixels = file.size.width() as usize * file.size.height() as usize;
        let memory = bytes.len() + pixels * samples + pixels * 3 / 2 + 4 * length;
        if memory > limits.lossy_memory {
            return Err(PageFailure::TooLarge);
        }
    }
    if let Some(stream) = file.lossless {
        let (width, height) = (file.size.width() as usize, file.size.height() as usize);
        if vp8l::code_groups(stream, width, height).ok_or_else(damaged)? > limits.code_groups {
            return Err(PageFailure::TooLarge);
        }
    }
    let exif = match file.exif {
        Some(block) => {
            limits.check_exif(block)?;
            exif::parse(block)
        }
        None => Exif::default(),
    };
    let icc = match file.icc {
        None => Icc::Absent,
        Some(profile) if profile.len() > limits.profile => Icc::Unusable,
        Some(profile) => Icc::Embedded(profile.to_vec()),
    };

    let decoder = WebPDecoder::new(Cursor::new(file.riff)).map_err(|_| damaged())?;
    let expected = if file.has_alpha {
        ColorType::Rgba8
    } else {
        ColorType::Rgb8
    };
    if decoder.dimensions() != (file.size.width(), file.size.height())
        || decoder.color_type() != expected
    {
        return Err(damaged());
    }
    let mut data = vec![0; usize::try_from(decoder.total_bytes()).map_err(|_| damaged())?];
    decoder.read_image(&mut data).map_err(|_| damaged())?;

    let (mut converter, profile) = RowConverter::new(Channels::Rgb, file.has_alpha, icc);
    converter.convert_in_place(&mut data, file.size.width() as usize)?;
    Ok(Decoded {
        size: file.size,
        channels: Channels::Rgb,
        data,
        profile,
        gray_tolerance: converter.gray_tolerance(),
        dpi: [exif.dpi, None],
        orientation: exif.orientation,
    })
}

struct Container<'a> {
    /// Contenedor sin los bytes que sobren detrás.
    riff: &'a [u8],
    size: PixelSize,
    has_alpha: bool,
    /// Flujo sin pérdida que se va a decodificar: la imagen o la transparencia
    /// de una con pérdida.
    lossless: Option<&'a [u8]>,
    /// Longitud de los datos de una imagen con pérdida.
    lossy_bytes: Option<usize>,
    exif: Option<&'a [u8]>,
    icc: Option<&'a [u8]>,
}

impl<'a> Container<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, PageFailure> {
        let (_, declared) = chunk_header(bytes).ok_or_else(damaged)?;
        let riff = declared
            .checked_add(CHUNK_HEADER_BYTES)
            .and_then(|length| bytes.get(..length))
            .ok_or_else(damaged)?;

        let mut rest = riff.get(12..).ok_or_else(damaged)?;
        let mut canvas = None;
        let mut frame = None;
        let (mut lossless, mut alpha, mut lossy_bytes) = (None, None, None);
        let (mut exif, mut icc) = (None, None);
        while !rest.is_empty() {
            let (kind, length) = chunk_header(rest).ok_or_else(damaged)?;
            let (data, after) = rest[CHUNK_HEADER_BYTES..]
                .split_at_checked(length)
                .ok_or_else(damaged)?;
            // Algunos codificadores omiten el relleno del último bloque.
            rest = after.get(length % 2..).unwrap_or_default();

            let is_first = canvas.is_none() && frame.is_none();
            match &kind {
                b"VP8X" if is_first => canvas = Some(Canvas::parse(data)?),
                b"ANIM" | b"ANMF" => {
                    return Err(PageFailure::Unsupported(UnsupportedVariant::Animated));
                }
                b"VP8 " if frame.is_none() => {
                    frame = Some(lossy_frame(data)?);
                    lossy_bytes = Some(length);
                }
                b"VP8L" if frame.is_none() => {
                    frame = Some(lossless_frame(data)?);
                    lossless = data.get(LOSSLESS_HEADER_BYTES..);
                }
                b"ALPH" => alpha = alpha.or(Some(data)),
                b"VP8X" | b"VP8 " | b"VP8L" => return Err(damaged()),
                b"EXIF" => exif = exif.or(Some(data)),
                b"ICCP" => icc = icc.or(Some(data)),
                _ => {}
            }
        }

        if canvas.as_ref().is_some_and(|canvas| canvas.is_animated) {
            return Err(PageFailure::Unsupported(UnsupportedVariant::Animated));
        }
        let (width, height, frame_alpha) = frame.ok_or_else(damaged)?;
        let has_alpha = match canvas {
            Some(canvas) if (canvas.width, canvas.height) != (width, height) => {
                return Err(damaged());
            }
            Some(canvas) => canvas.has_alpha,
            None => frame_alpha,
        };
        Ok(Self {
            riff,
            size: PixelSize::new(width, height).map_err(|_| damaged())?,
            has_alpha,
            lossless: lossless.or_else(|| alpha.filter(|_| has_alpha).and_then(compressed_alpha)),
            lossy_bytes,
            exif,
            icc,
        })
    }
}

fn chunk_header(bytes: &[u8]) -> Option<([u8; 4], usize)> {
    let (kind, rest) = bytes.split_first_chunk::<4>()?;
    let length = u32::from_le_bytes(*rest.first_chunk()?);
    Some((*kind, usize::try_from(length).ok()?))
}

/// Cabecera `VP8X`.
struct Canvas {
    is_animated: bool,
    has_alpha: bool,
    width: u32,
    height: u32,
}

impl Canvas {
    fn parse(data: &[u8]) -> Result<Self, PageFailure> {
        let &[flags, _, _, _, w0, w1, w2, h0, h1, h2, ..] = data else {
            return Err(damaged());
        };
        Ok(Self {
            is_animated: flags & FLAG_ANIMATION != 0,
            has_alpha: flags & FLAG_ALPHA != 0,
            width: u32::from_le_bytes([w0, w1, w2, 0]) + 1,
            height: u32::from_le_bytes([h0, h1, h2, 0]) + 1,
        })
    }
}

/// Dimensiones de un fotograma VP8, que no lleva transparencia propia.
fn lossy_frame(data: &[u8]) -> Result<(u32, u32, bool), PageFailure> {
    let &[_, _, _, 0x9D, 0x01, 0x2A, w0, w1, h0, h1, ..] = data else {
        return Err(damaged());
    };
    let side = |low, high| u32::from(u16::from_le_bytes([low, high]) & 0x3FFF);
    Ok((side(w0, w1), side(h0, h1), false))
}

/// Flujo sin pérdida de un bloque `ALPH`, si está comprimido.
fn compressed_alpha(data: &[u8]) -> Option<&[u8]> {
    let (&header, stream) = data.split_first()?;
    (header & 0b11 == 1).then_some(stream)
}

/// Dimensiones de una imagen VP8L y si usa transparencia.
fn lossless_frame(data: &[u8]) -> Result<(u32, u32, bool), PageFailure> {
    let &[0x2F, b0, b1, b2, b3, ..] = data else {
        return Err(damaged());
    };
    let header = u32::from_le_bytes([b0, b1, b2, b3]);
    Ok((
        (header & 0x3FFF) + 1,
        ((header >> 14) & 0x3FFF) + 1,
        header >> 28 & 1 != 0,
    ))
}
