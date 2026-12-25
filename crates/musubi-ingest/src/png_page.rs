//! Páginas PNG.
//!
//! `png` comprueba los CRC de los bloques críticos y la suma de los datos
//! comprimidos, pero solo si se leen todas las filas y se llega a `IEND`. Un
//! bloque auxiliar con el CRC incorrecto lo ignora: los que cambian la página,
//! `eXIf` y `pHYs`, se comprueban aquí.

use std::io::Cursor;

use musubi_domain::PixelSize;
use musubi_domain::stages::ingest::{PageFailure, UnsupportedVariant};
use png::{
    BitDepth, ColorType, Decoder, DecodingError, InterlaceInfo, Limits as DecoderLimits,
    Transformations, Unit,
};

use crate::color::{Channels, Icc, RowConverter};
use crate::exif::{self, Exif};
use crate::page::{Decoded, Limits, damaged};

const SIGNATURE_BYTES: usize = 8;
const METERS_PER_INCH: f64 = 0.0254;

/// Memoria que puede reservar el decodificador para una fila y para los
/// bloques de metadatos. Cabe una fila RGB de 700 000 píxeles a 16 bits.
const DECODER_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Decoded, PageFailure> {
    if chunks(bytes).any(|chunk| {
        matches!(chunk.get(4..8), Some(b"eXIf" | b"pHYs")) && !has_valid_checksum(chunk)
    }) {
        return Err(damaged());
    }

    let mut decoder = Decoder::new_with_limits(
        Cursor::new(bytes),
        DecoderLimits {
            bytes: DECODER_BYTES,
        },
    );
    // La paleta, los grises de menos de 8 bits y `tRNS` se expanden. Los
    // 16 bits se conservan: `png` los recortaría sin redondear.
    decoder.set_transformations(Transformations::EXPAND);
    decoder.set_ignore_text_chunk(true);
    // El perfil se extrae aparte, con su propio límite.
    decoder.set_ignore_iccp_chunk(true);

    let mut reader = decoder.read_info().map_err(failure)?;
    let info = reader.info();
    if info.animation_control.is_some() {
        return Err(PageFailure::Unsupported(UnsupportedVariant::Animated));
    }
    let size = PixelSize::new(info.width, info.height).map_err(|_| damaged())?;
    let dpi = info
        .pixel_dims
        .filter(|pixels| pixels.unit == Unit::Meter)
        .map(|pixels| {
            [pixels.xppu, pixels.yppu]
                .map(|pixels_per_meter| f64::from(pixels_per_meter) * METERS_PER_INCH)
        });

    let (color, depth) = reader.output_color_type();
    let (channels, has_alpha) = match color {
        ColorType::Grayscale => (Channels::Gray, false),
        ColorType::GrayscaleAlpha => (Channels::Gray, true),
        ColorType::Rgb => (Channels::Rgb, false),
        ColorType::Rgba => (Channels::Rgb, true),
        ColorType::Indexed => return Err(damaged()),
    };
    limits.check_image(size, channels.count() + usize::from(has_alpha))?;

    let (mut converter, profile) =
        RowConverter::new(channels, has_alpha, embedded_profile(bytes, limits));
    let output_row = size.width() as usize * channels.count();
    let mut data = vec![0; output_row * size.height() as usize];
    let mut pass_row = vec![0; output_row];
    let mut line = 0;
    while let Some(row) = reader.next_interlaced_row().map_err(failure)? {
        let target = match row.interlace() {
            InterlaceInfo::Null(_) => {
                let target = data.chunks_exact_mut(output_row).nth(line);
                line += 1;
                target.ok_or_else(damaged)?
            }
            InterlaceInfo::Adam7(_) => &mut pass_row,
        };
        if depth == BitDepth::Sixteen {
            converter.convert16(row.data(), target)?;
        } else {
            converter.convert8(row.data(), target)?;
        }
        if let InterlaceInfo::Adam7(pass) = row.interlace() {
            let samples = row.data().len() * 8 / (depth as usize);
            let pixels = samples / (channels.count() + usize::from(has_alpha));
            png::expand_interlaced_row(
                &mut data,
                output_row,
                &pass_row[..pixels * channels.count()],
                pass,
                channels.count() as u8 * 8,
            );
        }
    }
    reader.finish().map_err(failure)?;

    // `eXIf` puede ir después de los datos de la imagen.
    let exif = match &reader.info().exif_metadata {
        Some(block) => {
            limits.check_exif(block)?;
            exif::parse(block)
        }
        None => Exif::default(),
    };
    Ok(Decoded {
        size,
        channels,
        data,
        profile,
        gray_tolerance: converter.gray_tolerance(),
        // `eXIf` completa a `pHYs`.
        dpi: [dpi, exif.dpi],
        orientation: exif.orientation,
    })
}

fn failure(error: DecodingError) -> PageFailure {
    match error {
        DecodingError::LimitsExceeded => PageFailure::TooLarge,
        _ => damaged(),
    }
}

/// Perfil del bloque `iCCP`.
///
/// `png` descarta en silencio un perfil dañado, y aquí hay que distinguirlo de
/// un archivo sin perfil. Se descomprime con otro decodificador, sobre un PNG
/// mínimo que solo contiene ese bloque y con el límite del perfil.
fn embedded_profile(bytes: &[u8], limits: &Limits) -> Icc {
    /// Cabecera de un PNG de 1×1 en gris de 8 bits.
    const HEADER: &[u8] =
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0\x3a\x7e\x9b\x55";
    const IMAGE_DATA: &[u8] = b"\0\0\0\0IDAT";

    let Some(chunk) = chunks(bytes)
        .take_while(|chunk| chunk.get(4..8) != Some(b"IDAT"))
        .find(|chunk| chunk.get(4..8) == Some(b"iCCP"))
    else {
        return Icc::Absent;
    };
    if chunk.len() > limits.profile {
        return Icc::Unusable;
    }
    let single = [HEADER, chunk, IMAGE_DATA].concat();
    let profile = Decoder::new_with_limits(
        Cursor::new(single),
        DecoderLimits {
            // `png` descuenta también el bloque comprimido, cuyo búfer crece
            // al doble.
            bytes: 2 * chunk.len() + limits.profile,
        },
    )
    .read_info()
    .ok()
    .and_then(|reader| reader.info().icc_profile.clone());
    match profile {
        Some(profile) if profile.len() <= limits.profile => Icc::Embedded(profile.into_owned()),
        _ => Icc::Unusable,
    }
}

/// Bloques completos hasta `IEND`, con longitud, tipo y CRC.
fn chunks(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = bytes.get(SIGNATURE_BYTES..).unwrap_or_default();
    std::iter::from_fn(move || {
        let length = usize::try_from(u32::from_be_bytes(*rest.first_chunk()?)).ok()?;
        let (chunk, after) = rest.split_at_checked(length.checked_add(12)?)?;
        // Lo que haya detrás del final no es parte de la imagen.
        rest = if chunk.get(4..8) == Some(b"IEND") {
            &[]
        } else {
            after
        };
        Some(chunk)
    })
}

/// Compara el CRC-32 del tipo y los datos con el que cierra el bloque.
fn has_valid_checksum(chunk: &[u8]) -> bool {
    let Some((content, expected)) = chunk.get(4..).and_then(<[u8]>::split_last_chunk::<4>) else {
        return false;
    };
    let crc = !content.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            crc >> 1 ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
        })
    });
    crc == u32::from_be_bytes(*expected)
}
