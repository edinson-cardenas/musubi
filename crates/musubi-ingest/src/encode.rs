//! Codificación del recurso normalizado.

use std::io::{self, Write};

use musubi_domain::PixelFormat;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::NormalizedImage;
use png::{BitDepth, ColorType, Compression, Encoder};

/// Tamaño de cada bloque `IDAT`. Al escribirlos por partes no se guarda una
/// segunda copia de los datos comprimidos.
const IDAT_BYTES: usize = 64 * 1024;

/// Codifica la imagen normalizada como PNG de 8 bits, en gris o RGB y sin
/// metadatos.
///
/// La misma imagen produce siempre los mismos bytes con la misma versión de
/// las dependencias. Otra versión puede comprimir de otra manera, así que la
/// huella del recurso no sirve para comparar imágenes entre versiones.
pub fn encode_png(image: &NormalizedImage) -> Result<Vec<u8>, AdapterFailure> {
    write(image).map_err(AdapterFailure::from)
}

fn write(image: &NormalizedImage) -> io::Result<Vec<u8>> {
    let image = image.as_image();
    let color = match image.format() {
        PixelFormat::Gray8 => ColorType::Grayscale,
        PixelFormat::Rgb8 => ColorType::Rgb,
        PixelFormat::Rgba8 => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let mut encoded = Vec::new();
    let mut encoder = Encoder::new(&mut encoded, image.size().width(), image.size().height());
    encoder.set_color(color);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(Compression::Balanced);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(IDAT_BYTES)?;
    stream.write_all(image.view().data())?;
    stream.finish()?;
    writer.finish()?;
    Ok(encoded)
}
