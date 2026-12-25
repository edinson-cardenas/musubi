//! Pruebas del adaptador. Los archivos salen de `testing`, que no usa los
//! decodificadores que se prueban.

mod color;
mod folder;
mod hostile;
mod jpeg;
mod metadata;
mod png;
mod webp;

use std::num::NonZeroU32;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{DEFAULT_INGEST_DPI, IngestedPage, PageFailure};
use musubi_domain::{PixelFormat, ResolutionOrigin};

use crate::page::{self, LIMITS, Limits};
use crate::testing::*;

const DAMAGED: PageFailure = PageFailure::Damaged(AdapterFailure::InvalidData);

fn load(bytes: &[u8]) -> Result<IngestedPage, PageFailure> {
    load_with(bytes, &LIMITS)
}

fn load_with(bytes: &[u8], limits: &Limits) -> Result<IngestedPage, PageFailure> {
    page::normalize(bytes.to_vec(), DEFAULT_INGEST_DPI, limits)
}

/// Dimensiones y muestras de una página que se carga bien.
#[track_caller]
fn pixels(bytes: &[u8]) -> (u32, u32, PixelFormat, Vec<u8>) {
    let image = load(bytes).unwrap().image.into_image();
    let size = image.size();
    (
        size.width(),
        size.height(),
        image.format(),
        image.into_data(),
    )
}

/// DPI por eje que corresponden al tamaño físico de la página.
#[track_caller]
fn dpi(bytes: &[u8]) -> ([f64; 2], ResolutionOrigin) {
    let page = load(bytes).unwrap();
    let size = page.image.as_image().size();
    let dpi = [
        (size.width(), page.physical.width_pt()),
        (size.height(), page.physical.height_pt()),
    ]
    .map(|(pixels, points)| (f64::from(pixels) * 72.0 / f64::from(points) * 100.0).round() / 100.0);
    (dpi, page.resolution)
}

#[track_caller]
fn assert_near(actual: &[u8], expected: &[u8], tolerance: u8) {
    assert_eq!(actual.len(), expected.len());
    for (index, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            actual.abs_diff(expected) <= tolerance,
            "muestra {index}: {actual} y se esperaba {expected}"
        );
    }
}

/// WEBP sin pérdida con los píxeles indicados.
fn webp_lossless(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let color = match pixels.len() / (width * height) as usize {
        1 => image::ExtendedColorType::L8,
        3 => image::ExtendedColorType::Rgb8,
        _ => image::ExtendedColorType::Rgba8,
    };
    let mut bytes = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
        .encode(pixels, width, height, color)
        .unwrap();
    bytes
}

/// Datos del bloque `VP8L` de un WEBP sencillo.
fn vp8l(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let file = webp_lossless(width, height, pixels);
    let at = position(&file, b"VP8L");
    let length = u32::from_le_bytes(file[at + 4..at + 8].try_into().unwrap()) as usize;
    file[at + 8..][..length].to_vec()
}

/// JPEG del codificador de `image`, con las tablas Huffman estándar, que
/// tienen códigos de hasta 16 bits.
fn jpeg_standard(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let color = if pixels.len() == (width * height) as usize {
        image::ExtendedColorType::L8
    } else {
        image::ExtendedColorType::Rgb8
    };
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode(pixels, width, height, color)
        .unwrap();
    bytes
}

fn options_dpi(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap()
}
