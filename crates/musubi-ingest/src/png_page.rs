use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::Path;

use musubi_domain::stages::ingest::DEFAULT_INGEST_DPI;
use musubi_domain::{PageDimensions, PhysicalSize, PixelSize, ResolutionOrigin};
use png::{Decoder, DecodingError, Limits, PixelDimensions, Transformations, Unit};

use crate::IngestError;

/// Tamaño máximo de una página, tanto del archivo como de su imagen
/// decodificada a 8 bits por canal, que es como la mide el borrador.
const MAX_PAGE_BYTES: usize = 128 * 1024 * 1024;

/// Intervalo de resoluciones declaradas que se consideran utilizables. El
/// mínimo descarta también los DPI escritos por error como píxeles por metro:
/// 300 px/m serían 7,6 DPI.
const MIN_DECLARED_DPI: f64 = 20.0;
const MAX_DECLARED_DPI: f64 = 10_000.0;

const POINTS_PER_INCH: f64 = 72.0;
const METERS_PER_INCH: f64 = 0.0254;

/// Página PNG comprobada, con el archivo sin modificar.
#[derive(Clone, PartialEq)]
pub struct PngPage {
    pub bytes: Vec<u8>,
    pub dimensions: PageDimensions,
    pub resolution: ResolutionOrigin,
}

impl fmt::Debug for PngPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PngPage")
            .field("dimensions", &self.dimensions)
            .field("resolution", &self.resolution)
            .finish_non_exhaustive()
    }
}

/// Lee un PNG y lo decodifica por completo para rechazar archivos dañados o
/// truncados. No normaliza la imagen: `bytes` es el archivo tal como estaba.
///
/// El tamaño físico sale de `pHYs`. Si falta, no usa metros o su valor no es
/// utilizable en algún eje, se asume [`DEFAULT_INGEST_DPI`] en ambos.
pub fn read_png_page(path: &Path) -> Result<PngPage, IngestError> {
    let bytes = read_limited(path)
        .map_err(|source| IngestError::ReadPage {
            path: path.to_path_buf(),
            source,
        })?
        .ok_or_else(|| IngestError::PageTooLarge {
            path: path.to_path_buf(),
        })?;
    let (dimensions, resolution) = inspect(&bytes).map_err(|source| match source {
        DecodingError::LimitsExceeded => IngestError::PageTooLarge {
            path: path.to_path_buf(),
        },
        source => IngestError::DecodePage {
            path: path.to_path_buf(),
            source,
        },
    })?;
    Ok(PngPage {
        bytes,
        dimensions,
        resolution,
    })
}

/// Devuelve `None` si el archivo supera [`MAX_PAGE_BYTES`].
fn read_limited(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = File::open(path)?;
    let Some(size) = usize::try_from(file.metadata()?.len())
        .ok()
        .filter(|&size| size <= MAX_PAGE_BYTES)
    else {
        return Ok(None);
    };
    let mut bytes = Vec::with_capacity(size);
    // El archivo puede crecer después de consultar su tamaño.
    file.take(MAX_PAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() <= MAX_PAGE_BYTES).then_some(bytes))
}

fn inspect(bytes: &[u8]) -> Result<(PageDimensions, ResolutionOrigin), DecodingError> {
    let mut decoder = Decoder::new_with_limits(
        Cursor::new(bytes),
        Limits {
            bytes: MAX_PAGE_BYTES,
        },
    );
    decoder.set_transformations(Transformations::normalize_to_color8());
    // Los metadatos no se usan aquí y no deben consumir el límite de la imagen.
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);

    let mut reader = decoder.read_info()?;
    if reader
        .output_buffer_size()
        .is_none_or(|size| size > MAX_PAGE_BYTES)
    {
        return Err(DecodingError::LimitsExceeded);
    }
    let info = reader.info();
    let page = page_dimensions(info.width, info.height, info.pixel_dims);

    // Por filas, para no reservar la imagen completa solo para comprobarla.
    while reader.next_row()?.is_some() {}
    reader.finish()?;
    Ok(page)
}

fn page_dimensions(
    width: u32,
    height: u32,
    declared: Option<PixelDimensions>,
) -> (PageDimensions, ResolutionOrigin) {
    let declared = declared
        .filter(|pixels| pixels.unit == Unit::Meter)
        .map(|pixels| {
            [pixels.xppu, pixels.yppu]
                .map(|pixels_per_meter| f64::from(pixels_per_meter) * METERS_PER_INCH)
        })
        .filter(|dpi| {
            dpi.iter()
                .all(|dpi| (MIN_DECLARED_DPI..=MAX_DECLARED_DPI).contains(dpi))
        });
    let ([x_dpi, y_dpi], resolution) = match declared {
        Some(dpi) => (dpi, ResolutionOrigin::Declared),
        None => (
            [f64::from(DEFAULT_INGEST_DPI.get()); 2],
            ResolutionOrigin::Assumed,
        ),
    };

    let points = |pixels: u32, dpi: f64| (f64::from(pixels) * POINTS_PER_INCH / dpi) as f32;
    let work = PixelSize::new(width, height).expect("el decodificador rechaza lados nulos");
    let physical = PhysicalSize::new(points(width, x_dpi), points(height, y_dpi))
        .expect("los lados y la resolución son positivos y acotados");
    (PageDimensions::new(work, physical), resolution)
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;

    use png::{BitDepth, ColorType, Encoder};

    use super::*;

    const WIDTH: u32 = 600;
    const HEIGHT: u32 = 300;
    const PHYS_300_DPI: u32 = 11_811;

    fn encode(pixel_dims: Option<PixelDimensions>) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = Encoder::new(&mut bytes, WIDTH, HEIGHT);
        encoder.set_color(ColorType::Grayscale);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_pixel_dims(pixel_dims);
        let pixels: Vec<u8> = (0..WIDTH * HEIGHT)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        bytes
    }

    fn per_meter(xppu: u32, yppu: u32) -> Option<PixelDimensions> {
        Some(PixelDimensions {
            xppu,
            yppu,
            unit: Unit::Meter,
        })
    }

    fn read(bytes: &[u8]) -> Result<PngPage, IngestError> {
        let input = tempfile::tempdir().unwrap();
        let path = input.path().join("page.png");
        fs::write(&path, bytes).unwrap();
        read_png_page(&path)
    }

    fn assert_size(page: &PngPage, width_pt: f32, height_pt: f32) {
        assert_eq!(
            page.dimensions.work(),
            PixelSize::new(WIDTH, HEIGHT).unwrap()
        );
        let physical = page.dimensions.physical();
        assert!(
            (physical.width_pt() - width_pt).abs() < 0.01
                && (physical.height_pt() - height_pt).abs() < 0.01,
            "{physical:?}"
        );
    }

    fn assert_assumed(bytes: &[u8]) {
        let page = read(bytes).unwrap();
        assert_eq!(page.resolution, ResolutionOrigin::Assumed);
        assert_size(&page, 144.0, 72.0);
    }

    fn position(bytes: &[u8], kind: &[u8; 4]) -> usize {
        bytes
            .windows(4)
            .position(|window| window == kind.as_slice())
            .unwrap()
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(u32::MAX, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        })
    }

    /// Sustituye los datos de un bloque y actualiza su CRC.
    fn patch_chunk(bytes: &mut [u8], kind: &[u8; 4], offset: usize, data: &[u8]) {
        let start = position(bytes, kind);
        let length = u32::from_be_bytes(bytes[start - 4..start].try_into().unwrap()) as usize;
        let end = start + 4 + length;
        bytes[start + 4 + offset..][..data.len()].copy_from_slice(data);
        let crc = crc32(&bytes[start..end]);
        bytes[end..end + 4].copy_from_slice(&crc.to_be_bytes());
    }

    #[test]
    fn declared_resolution_gives_the_physical_size_of_each_axis() {
        let page = read(&encode(per_meter(PHYS_300_DPI, PHYS_300_DPI / 2))).unwrap();
        assert_eq!(page.resolution, ResolutionOrigin::Declared);
        assert_size(&page, 144.0, 144.012);
    }

    #[test]
    fn declared_72_dpi_is_not_replaced_by_the_default() {
        let page = read(&encode(per_meter(2_835, 2_835))).unwrap();
        assert_eq!(page.resolution, ResolutionOrigin::Declared);
        assert_size(&page, 599.925, 299.963);
    }

    /// 20 DPI son 787,4 px/m y 10 000 DPI son 393 700,8 px/m: cada pareja son
    /// los dos enteros contiguos al límite. El otro eje es siempre válido.
    #[test]
    fn declared_resolution_is_accepted_up_to_each_limit() {
        for (inside, outside, inside_dpi) in
            [(788, 787, 20.015_2_f32), (393_700, 393_701, 9_999.98_f32)]
        {
            let long = WIDTH as f32 * 72.0 / inside_dpi;
            let short = HEIGHT as f32 * 72.0 / inside_dpi;

            let page = read(&encode(per_meter(inside, PHYS_300_DPI))).unwrap();
            assert_eq!(page.resolution, ResolutionOrigin::Declared, "{inside}");
            assert_size(&page, long, 72.0);
            let page = read(&encode(per_meter(PHYS_300_DPI, inside))).unwrap();
            assert_eq!(page.resolution, ResolutionOrigin::Declared, "{inside}");
            assert_size(&page, 144.0, short);

            assert_assumed(&encode(per_meter(outside, PHYS_300_DPI)));
            assert_assumed(&encode(per_meter(PHYS_300_DPI, outside)));
        }
    }

    #[test]
    fn missing_or_unitless_resolution_is_assumed() {
        assert_assumed(&encode(None));
        assert_assumed(&encode(Some(PixelDimensions {
            xppu: 2_835,
            yppu: 2_835,
            unit: Unit::Unspecified,
        })));

        let mut unknown_unit = encode(per_meter(2_835, 2_835));
        patch_chunk(&mut unknown_unit, b"pHYs", 8, &[7]);
        assert_assumed(&unknown_unit);
    }

    #[test]
    fn unusable_resolution_in_any_axis_is_assumed() {
        for (xppu, yppu) in [
            (0, 0),
            (0, PHYS_300_DPI),
            (PHYS_300_DPI, 0),
            (1, 1),
            (300, 300),
            (PHYS_300_DPI, u32::MAX),
            (u32::MAX, u32::MAX),
        ] {
            assert_assumed(&encode(per_meter(xppu, yppu)));
        }
    }

    #[test]
    fn returned_bytes_are_the_original_file() {
        let mut bytes = encode(per_meter(PHYS_300_DPI, PHYS_300_DPI));
        bytes.extend_from_slice(b"datos tras IEND");
        assert_eq!(read(&bytes).unwrap().bytes, bytes);
    }

    #[test]
    fn debug_omits_the_page_content() {
        let page = read(&encode(None)).unwrap();
        assert!(!format!("{page:?}").contains("bytes"));
    }

    #[test]
    fn truncated_or_damaged_pages_fail_to_decode() {
        let bytes = encode(None);
        let data = position(&bytes, b"IDAT") + 4;
        let end = position(&bytes, b"IEND") - 4;
        let last = bytes.len() - 1;
        for length in [0, 20, data, data + (end - data) / 2, end - 1, end, last] {
            let error = read(&bytes[..length]).unwrap_err();
            assert!(
                matches!(error, IngestError::DecodePage { .. }),
                "{length}: {error:?}"
            );
            assert!(error.source().is_some());
        }

        let mut damaged = bytes;
        damaged[data + (end - data) / 2] ^= 0xFF;
        assert!(matches!(
            read(&damaged),
            Err(IngestError::DecodePage { .. })
        ));
    }

    /// Los datos comprimidos y los CRC son correctos: solo se detecta al leer
    /// todas las filas.
    #[test]
    fn pages_with_fewer_rows_than_declared_fail_to_decode() {
        for height in [HEIGHT + 1, HEIGHT * 2] {
            let mut bytes = encode(None);
            patch_chunk(&mut bytes, b"IHDR", 4, &height.to_be_bytes());
            let error = read(&bytes).unwrap_err();
            assert!(
                matches!(error, IngestError::DecodePage { .. }),
                "{height}: {error:?}"
            );
        }
    }

    #[test]
    fn other_file_types_fail_to_decode() {
        assert!(matches!(
            read(b"\xFF\xD8\xFF\xE0 esto no es un PNG"),
            Err(IngestError::DecodePage { .. })
        ));
    }

    #[test]
    fn unreadable_files_are_not_reported_as_damaged() {
        let input = tempfile::tempdir().unwrap();
        assert!(matches!(
            read_png_page(&input.path().join("missing.png")),
            Err(IngestError::ReadPage { .. })
        ));
    }

    /// Los datos de imagen siguen siendo los de la página pequeña: si se
    /// llegara a decodificar, el error sería de decodificación.
    #[test]
    fn oversized_dimensions_are_rejected_before_decoding() {
        for (width, height) in [
            (12_000, 12_000),
            (1, 0x7FFF_FFFF),
            (0x7FFF_FFFF, 1),
            (0x7FFF_FFFF, 0x7FFF_FFFF),
        ] {
            let mut bytes = encode(None);
            let size = [u32::to_be_bytes(width), u32::to_be_bytes(height)].concat();
            patch_chunk(&mut bytes, b"IHDR", 0, &size);
            let error = read(&bytes).unwrap_err();
            assert!(
                matches!(error, IngestError::PageTooLarge { .. }),
                "{width}x{height}: {error:?}"
            );
        }
    }

    #[test]
    fn zero_dimensions_fail_to_decode() {
        let mut bytes = encode(None);
        patch_chunk(&mut bytes, b"IHDR", 0, &[0; 4]);
        assert!(matches!(read(&bytes), Err(IngestError::DecodePage { .. })));
    }

    #[test]
    fn oversized_files_are_rejected_without_reading_them() {
        let input = tempfile::tempdir().unwrap();
        let path = input.path().join("page.png");
        File::create(&path)
            .unwrap()
            .set_len(MAX_PAGE_BYTES as u64 + 1)
            .unwrap();
        assert!(matches!(
            read_png_page(&path),
            Err(IngestError::PageTooLarge { .. })
        ));
    }
}
