//! Carga de una página: lectura acotada, formato, resolución y orientación.

use std::fs::{self, File};
use std::io::{self, Read};
use std::num::NonZeroU32;
use std::path::Path;

use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageFormat, RgbImage};
use musubi_domain::geometry::MAX_PAGE_SIDE;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestedPage, NormalizedImage, PageFailure, ProfileOutcome, UnsupportedVariant,
};
use musubi_domain::{Fingerprint, PhysicalSize, PixelSize, ResolutionOrigin};
use sha2::{Digest, Sha256};

use crate::color::Channels;
use crate::{jpeg, png_page, webp};

const MIB: usize = 1024 * 1024;

/// Tamaño máximo de un archivo de página. Uno mayor es
/// [`PageFailure::TooLarge`] y no se lee.
pub const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// Límites de una página. Se comprueban antes de reservar lo que miden, con dos
/// excepciones: `png` ya ha copiado el bloque EXIF cuando se compara, y lo acota
/// su propio presupuesto de metadatos (`png_page`); y el archivo de una imagen
/// incrustada en un PDF se copia antes de poder medirlo, así que solo lo acota
/// el tamaño del PDF (`pdf::embedded`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Bytes del archivo.
    pub(crate) file: usize,
    /// Bytes de la imagen decodificada a 8 bits por canal, incluida la
    /// transparencia.
    pub(crate) image: usize,
    /// Píxeles de cada lado.
    pub(crate) side: u32,
    /// Bytes del perfil ICC. Uno mayor se considera dañado.
    pub(crate) profile: usize,
    /// Bytes del bloque EXIF.
    pub(crate) exif: usize,
    /// Bytes de coeficientes que retiene el decodificador JPEG cuando la
    /// imagen viene en varias pasadas.
    pub(crate) coefficients: usize,
    /// Grupos de códigos Huffman de un WEBP sin pérdida.
    pub(crate) code_groups: usize,
    /// Memoria total que necesita un WEBP con pérdida, incluido el archivo.
    pub(crate) lossy_memory: usize,
}

pub(crate) const LIMITS: Limits = Limits {
    file: MAX_FILE_BYTES as usize,
    image: 128 * MIB,
    side: MAX_PAGE_SIDE,
    profile: 4 * MIB,
    exif: MIB,
    // Admite cualquier JPEG progresivo dentro del límite de imagen. Uno
    // secuencial con las componentes en pasadas separadas retiene el doble: en
    // 4:4:4 se rechaza a partir de unos 25 megapíxeles (12 bytes por píxel).
    coefficients: 288 * MIB,
    // Las tablas de un grupo ocupan hasta unos 20 KiB. `libwebp` nunca genera
    // más de 2 600 grupos.
    code_groups: 3_072,
    // Con el perfil y los búferes pequeños, una página no pasa de 560 MiB.
    lossy_memory: 552 * MIB,
};

impl Limits {
    /// Comprueba el tamaño de una imagen de `samples` muestras por píxel.
    pub(crate) fn check_image(&self, size: PixelSize, samples: usize) -> Result<(), PageFailure> {
        let bytes = usize::try_from(size.pixel_count())
            .ok()
            .and_then(|pixels| pixels.checked_mul(samples));
        let has_valid_sides = size.width().max(size.height()) <= self.side;
        if has_valid_sides && bytes.is_some_and(|bytes| bytes <= self.image) {
            Ok(())
        } else {
            Err(PageFailure::TooLarge)
        }
    }

    /// Rechaza la página en lugar de ignorar el bloque: podría contener la
    /// orientación.
    pub(crate) fn check_exif(&self, block: &[u8]) -> Result<(), PageFailure> {
        if block.len() <= self.exif {
            Ok(())
        } else {
            Err(PageFailure::TooLarge)
        }
    }
}

/// Intervalo de resoluciones declaradas que se consideran utilizables. El
/// mínimo descarta también los DPI escritos por error como píxeles por metro:
/// 300 px/m serían 7,6 DPI.
const MIN_DECLARED_DPI: f64 = 20.0;
const MAX_DECLARED_DPI: f64 = 10_000.0;
/// Muchos programas y webs escriben 72 DPI por defecto: si es lo que declaran los
/// dos ejes, no dice nada del tamaño de la página (§6.3).
const PLACEHOLDER_DPI: f64 = 72.0;
/// Lo que puede apartarse de 72 al guardarse en enteros por metro (71,98 o 72,01) o
/// por centímetro (71,12). Deja fuera 71 y 73, también cuando `pHYs` los redondea a
/// 71,02 y a 72,9996.
const PLACEHOLDER_TOLERANCE: f64 = 0.9;

pub(crate) const POINTS_PER_INCH: f64 = 72.0;

/// Imagen decodificada, con el color normalizado y sin orientar.
pub(crate) struct Decoded {
    pub(crate) size: PixelSize,
    pub(crate) channels: Channels,
    /// Muestras de 8 bits sin transparencia.
    pub(crate) data: Vec<u8>,
    pub(crate) profile: ProfileOutcome,
    /// Diferencia entre canales que se debe al redondeo del perfil.
    pub(crate) gray_tolerance: u8,
    /// Resoluciones declaradas por eje, de mayor a menor prioridad.
    pub(crate) dpi: [Option<[f64; 2]>; 2],
    pub(crate) orientation: Orientation,
}

impl Decoded {
    /// Pasa a un canal una imagen RGB sin ningún píxel de color (§6.3). WEBP no
    /// tiene formato gris, y muchas páginas grises se guardan en RGB.
    ///
    /// Es exacto, salvo por el nivel de redondeo de una página que ya era
    /// neutra antes de aplicar su perfil. Compacta sobre el mismo búfer.
    pub(crate) fn reduce_to_gray(&mut self) {
        if self.channels != Channels::Rgb {
            return;
        }
        let (pixels, _) = self.data.as_chunks::<3>();
        let has_color = pixels.iter().any(|pixel| {
            let [red, green, blue] = *pixel;
            red.max(green).max(blue) - red.min(green).min(blue) > self.gray_tolerance
        });
        if has_color {
            return;
        }
        let count = pixels.len();
        for index in 0..count {
            self.data[index] = self.data[3 * index + 1];
        }
        self.data.truncate(count);
        self.channels = Channels::Gray;
    }
}

pub(crate) fn damaged() -> PageFailure {
    PageFailure::Damaged(AdapterFailure::InvalidData)
}

pub(crate) fn load(
    path: &Path,
    default_dpi: NonZeroU32,
    limits: &Limits,
) -> Result<IngestedPage, PageFailure> {
    let bytes = read_limited(path, limits.file)
        .map_err(|error| PageFailure::Unreadable(error.into()))?
        .ok_or(PageFailure::TooLarge)?;
    normalize(bytes, default_dpi, limits)
}

/// Lee el archivo entero, o devuelve `None` si supera el límite.
fn read_limited(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    // Antes de abrirlo: abrir otra cosa que un archivo podría no terminar.
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let Some(size) = usize::try_from(metadata.len())
        .ok()
        .filter(|&size| size <= limit)
    else {
        return Ok(None);
    };
    let mut bytes = Vec::with_capacity(size);
    // El archivo puede crecer después de consultar su tamaño.
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() <= limit).then_some(bytes))
}

/// Decodifica y normaliza los bytes de un archivo. Toma el búfer para
/// liberarlo antes de orientar la imagen.
pub(crate) fn normalize(
    bytes: Vec<u8>,
    default_dpi: NonZeroU32,
    limits: &Limits,
) -> Result<IngestedPage, PageFailure> {
    let source_fingerprint = Fingerprint::from_bytes(Sha256::digest(&bytes).into());
    let mut decoded = decode(bytes, limits)?;
    decoded.reduce_to_gray();

    let declared = decoded.dpi.into_iter().flatten().find(|dpi| {
        let is_usable = |axis: &f64| (MIN_DECLARED_DPI..=MAX_DECLARED_DPI).contains(axis);
        let is_placeholder = |axis: &f64| (axis - PLACEHOLDER_DPI).abs() < PLACEHOLDER_TOLERANCE;
        dpi.iter().all(is_usable) && !dpi.iter().all(is_placeholder)
    });
    let ([x_dpi, y_dpi], resolution) = match declared {
        Some(dpi) => (dpi, ResolutionOrigin::Declared),
        None => ([f64::from(default_dpi.get()); 2], ResolutionOrigin::Assumed),
    };
    let points = |pixels: u32, dpi: f64| (f64::from(pixels) * POINTS_PER_INCH / dpi) as f32;
    // El tamaño físico sigue a cada eje de la imagen guardada y se gira con
    // ella, de modo que la resolución de cada eje no cambia de sentido.
    let (mut width_pt, mut height_pt) = (
        points(decoded.size.width(), x_dpi),
        points(decoded.size.height(), y_dpi),
    );
    if swaps_axes(decoded.orientation) {
        std::mem::swap(&mut width_pt, &mut height_pt);
    }
    let physical = PhysicalSize::new(width_pt, height_pt).map_err(|_| damaged())?;

    Ok(IngestedPage {
        profile: decoded.profile,
        image: oriented(decoded)?,
        physical,
        resolution,
        source_fingerprint,
        pdf: None,
    })
}

/// Decodifica según el contenido, sea cual sea la extensión.
fn decode(bytes: Vec<u8>, limits: &Limits) -> Result<Decoded, PageFailure> {
    match image::guess_format(&bytes) {
        Ok(ImageFormat::Png) => png_page::decode(&bytes, limits),
        Ok(ImageFormat::Jpeg) => jpeg::decode(bytes, limits),
        Ok(ImageFormat::WebP) => webp::decode(&bytes, limits),
        Ok(_) => Err(PageFailure::Unsupported(UnsupportedVariant::Format)),
        Err(_) if is_other_image(&bytes) => {
            Err(PageFailure::Unsupported(UnsupportedVariant::Format))
        }
        Err(_) => Err(damaged()),
    }
}

/// Formatos de imagen habituales que `image` no reconoce: HEIF y las variantes
/// de AVIF, JPEG XL, JPEG 2000, BigTIFF y PSD.
fn is_other_image(bytes: &[u8]) -> bool {
    const SIGNATURES: [&[u8]; 7] = [
        b"\xFF\x0A",
        b"\0\0\0\x0CJXL \r\n\x87\n",
        b"\0\0\0\x0CjP  \r\n\x87\n",
        b"\xFF\x4F\xFF\x51",
        b"II+\0",
        b"MM\0+",
        b"8BPS",
    ];
    const BRANDS: [&[u8]; 8] = [
        b"avif", b"avis", b"heic", b"heix", b"hevc", b"heim", b"mif1", b"msf1",
    ];
    SIGNATURES
        .iter()
        .any(|signature| bytes.starts_with(signature))
        || (bytes.get(4..8) == Some(b"ftyp")
            && bytes
                .get(8..12)
                .is_some_and(|brand| BRANDS.contains(&brand)))
}

const fn swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Aplica la orientación. Los giros de 90° reservan una segunda imagen.
pub(crate) fn oriented(decoded: Decoded) -> Result<NormalizedImage, PageFailure> {
    let (width, height) = (decoded.size.width(), decoded.size.height());
    let mut image = match decoded.channels {
        Channels::Gray => {
            GrayImage::from_raw(width, height, decoded.data).map(DynamicImage::ImageLuma8)
        }
        Channels::Rgb => {
            RgbImage::from_raw(width, height, decoded.data).map(DynamicImage::ImageRgb8)
        }
    }
    .ok_or_else(damaged)?;
    image.apply_orientation(decoded.orientation);

    let size = PixelSize::new(image.width(), image.height()).map_err(|_| damaged())?;
    let mut data = image.into_bytes();
    // Al quitar la transparencia o el color sobra parte del búfer.
    data.shrink_to_fit();
    match decoded.channels {
        Channels::Gray => NormalizedImage::gray8(size, data),
        Channels::Rgb => NormalizedImage::rgb8(size, data),
    }
    .map_err(|_| damaged())
}
