//! Memoria máxima que reserva la carga de una página.
//!
//! Mide las reservas reales con un asignador que las cuenta, así que cubre
//! también lo que reservan las dependencias. Es una sola prueba porque el
//! contador es de todo el proceso. El único código `unsafe` del crate es este
//! asignador, que delega en el del sistema.

#[path = "../src/pdf/testing.rs"]
mod pdf_testing;
#[path = "../src/testing.rs"]
mod testing;

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestOptions, IngestRequest, IngestSource, IngestedPage, Ingestor, PageFailure,
    ProfileOutcome,
};
use musubi_ingest::LocalIngestor;
use testing::*;

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(bytes: usize) {
    PEAK.fetch_max(CURRENT.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}

// SAFETY: cada llamada se delega sin cambios en `System`, que cumple el
// contrato; los contadores son atómicos y no reservan memoria.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: quien llama cumple el contrato de `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: quien llama cumple el contrato de `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CURRENT.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` procede de `System` con este mismo `layout`.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Mientras copia conviven el búfer antiguo y el nuevo.
        grow(size);
        CURRENT.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` procede de `System` con este mismo `layout`.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: usize = 1024 * 1024;

/// Carga el único archivo de la carpeta y devuelve el resultado y el máximo
/// reservado durante la carga, incluida la lectura.
fn measure(folder: &Path, bytes: &[u8]) -> (Result<IngestedPage, PageFailure>, usize) {
    fs::write(folder.join("page.png"), bytes).unwrap();
    let source = IngestSource::ImageFolder(folder.to_path_buf());
    let (mut pages, _) = load_all(&LocalIngestor::default(), source);
    pages.remove(0)
}

type Measured = (Result<IngestedPage, PageFailure>, usize);

/// Carga todas las páginas del origen. Devuelve cada una con el máximo que
/// reservó, y el máximo que reservó la apertura.
fn load_all(ingestor: &LocalIngestor, source: IngestSource) -> (Vec<Measured>, usize) {
    let request = IngestRequest {
        source,
        options: IngestOptions::default(),
    };
    let (source, opening) = peak(|| ingestor.open(&request, &|| false).unwrap());
    let pages = source.pages().iter().map(|page| {
        let (result, peak) = peak(|| source.load(page));
        let result = result.map_err(|error| match error {
            IngestError::Page { failure, .. } => failure,
            error => panic!("{error:?}"),
        });
        (result, peak)
    });
    (pages.collect(), opening)
}

fn peak<T>(run: impl FnOnce() -> T) -> (T, usize) {
    let before = CURRENT.load(Relaxed);
    PEAK.store(before, Relaxed);
    let result = run();
    (result, PEAK.load(Relaxed) - before)
}

/// Texto `mluc` cuyos registros apuntan todos a los mismos bytes: el lector de
/// perfiles copiaría 1 MiB por registro.
fn repeated_text() -> Vec<u8> {
    let (records, length) = (2_000_u32, MIB as u32);
    let mut tag = b"mluc\0\0\0\0".to_vec();
    tag.extend_from_slice(&records.to_be_bytes());
    tag.extend_from_slice(&12_u32.to_be_bytes());
    for _ in 0..records + 1 {
        tag.extend_from_slice(b"esES");
        tag.extend_from_slice(&length.to_be_bytes());
        tag.extend_from_slice(&64_u32.to_be_bytes());
    }
    tag.resize(64 + MIB, b'a');
    tag
}

#[test]
fn memory_stays_within_the_limits() {
    let folder = tempfile::tempdir().unwrap();
    let damaged = PageFailure::Damaged(AdapterFailure::InvalidData);
    let too_large = PageFailure::TooLarge;

    // Archivos diminutos que declaran imágenes enormes.
    let png = |width: u32, height: u32| {
        let mut bytes = Png::new(1, 1, RGBA, 16, vec![0; 8]).bytes();
        let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
        header.extend_from_slice(&[16, RGBA, 0, 0, 0]);
        bytes[8..33].copy_from_slice(&png_chunk(b"IHDR", &header));
        bytes
    };
    let jpeg = |marker: u8, side: u16| {
        let jpeg = Jpeg::flat(8, 8, 3, |_, _, _| 0);
        let mut bytes = jpeg.sequential();
        let at = position(&bytes, &[0xFF, 0xC0]);
        bytes[at + 1] = marker;
        bytes[at + 5..at + 7].copy_from_slice(&side.to_be_bytes());
        bytes[at + 7..at + 9].copy_from_slice(&side.to_be_bytes());
        bytes
    };
    let several_scans = {
        let mut bytes = Jpeg::flat(8, 8, 3, |_, _, _| 0).separate();
        let at = position(&bytes, &[0xFF, 0xC0]);
        bytes[at + 5..at + 9].copy_from_slice(&[0x17, 0x70, 0x17, 0x70]);
        bytes
    };
    let frame = vp8(16_383, 16_383, [64, 64]);
    let mut long_chunk = b"\x89PNG\r\n\x1a\n".to_vec();
    long_chunk.extend_from_slice(&u32::MAX.to_be_bytes());
    long_chunk.extend_from_slice(b"IHDR");
    for (name, bytes, failure) in [
        ("PNG alto y ancho", png(0x7FFF_FFFF, 0x7FFF_FFFF), too_large),
        ("PNG de una fila", png(0x7FFF_FFFF, 1), too_large),
        ("PNG de una columna", png(1, 0x7FFF_FFFF), too_large),
        ("PNG con un bloque enorme", long_chunk, damaged),
        ("JPEG", jpeg(0xC0, 65_535), too_large),
        ("JPEG progresivo", jpeg(0xC2, 65_535), too_large),
        // Cabe en el límite, pero no trae los datos: no se llega a decodificar.
        ("JPEG incompleto", jpeg(0xC0, 6_000), damaged),
        // 6 000×6 000 en pasadas separadas: la imagen cabe y sus coeficientes no.
        ("JPEG en varias pasadas", several_scans, too_large),
        ("WEBP", riff(&[(b"VP8 ", &frame)]), too_large),
        (
            "WEBP con otro lienzo",
            riff(&[(b"VP8X", &vp8x(0, 1, 1)), (b"VP8 ", &frame)]),
            damaged,
        ),
    ] {
        let (result, peak) = measure(folder.path(), &bytes);
        assert_eq!(result, Err(failure), "{name}");
        assert!(peak < MIB, "{name}: {peak} bytes");
    }

    // WEBP de un píxel que anuncia 65 536 grupos de códigos completos, en la
    // imagen y en la transparencia: el decodificador reservaría más de 500 MiB.
    let groups = vp8l_groups(1, 1, 4, 65_536);
    for (name, bytes) in [
        ("VP8L", riff(&[(b"VP8L", &vp8l_chunk(1, 1, &groups))])),
        (
            "ALPH",
            riff(&[
                (b"VP8X", &vp8x(0b1_0000, 1, 1)),
                (b"ALPH", &[&[1], groups.as_slice()].concat()),
                (b"VP8 ", &vp8(1, 1, [64, 64])),
            ]),
        ),
    ] {
        let (result, peak) = measure(folder.path(), &bytes);
        assert_eq!(result, Err(too_large), "{name}");
        assert!(peak < bytes.len() + MIB, "{name}: {peak} bytes");
    }
    // Con 2 600, el máximo que usa `libwebp`, es una página válida.
    let groups = vp8l_groups(832, 800, 16, 2_600);
    let bytes = riff(&[(b"VP8L", &vp8l_chunk(832, 800, &groups))]);
    let (result, peak) = measure(folder.path(), &bytes);
    assert!(result.is_ok(), "{result:?}");
    assert!(peak < 32 * MIB, "WEBP con muchos grupos: {peak} bytes");

    // Los datos de un WEBP con pérdida se copian varias veces: 8 MiB y pico, sin
    // completar un grupo de cuatro bytes, son el peor caso.
    let frame = vp8(400, 600, [30_000, 8 * MIB + 1]);
    let bytes = riff(&[(b"VP8 ", &frame)]);
    let (result, peak) = measure(folder.path(), &bytes);
    assert!(result.is_ok(), "{result:?}");
    let expected = bytes.len() + 400 * 608 * 9 / 2 + 4 * frame.len();
    assert!(peak < expected + MIB / 2, "WEBP con pérdida: {peak} bytes");

    // Perfiles que ocupan mucho más al leerlos que en el archivo.
    let mut tags = vec![(b"desc", repeated_text())];
    for (signature, colorant) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().zip(SRGB_COLORANTS) {
        tags.push((signature, xyz(colorant)));
    }
    for signature in [b"rTRC", b"gTRC", b"bTRC"] {
        tags.push((signature, srgb_curve()));
    }
    let expanding = Png::new(1, 1, RGB, 8, vec![0; 3]).with_profile(&icc(b"RGB ", &tags));
    let (result, peak) = measure(folder.path(), &expanding.bytes());
    assert_eq!(result.unwrap().profile, ProfileOutcome::Converted);
    assert!(peak < 16 * MIB, "perfil con textos: {peak} bytes");

    // 32 MiB de ceros comprimidos en un bloque `iCCP`.
    let mut compressed = Vec::new();
    let mut info = png::Info::with_size(1, 1);
    info.icc_profile = Some(vec![0; 32 * MIB].into());
    let encoder = png::Encoder::with_info(&mut compressed, info).unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.finish().unwrap();
    assert!(compressed.len() < MIB, "{}", compressed.len());
    let (result, peak) = measure(folder.path(), &compressed);
    assert_eq!(result.unwrap().profile, ProfileOutcome::Damaged);
    assert!(peak < 8 * MIB, "perfil comprimido: {peak} bytes");

    // Páginas válidas: el máximo, en función del archivo y de la imagen. El
    // margen es menor que otra copia de la imagen.
    let (width, height) = (400, 600);
    let pixels = (width * height) as usize;
    let mut random = Random(1);
    let rgb: Vec<u8> = (0..pixels * 3).map(|_| random.below(256) as u8).collect();
    let mut standard = Vec::new();
    JpegEncoder::new(&mut standard)
        .encode(&rgb, width, height, ExtendedColorType::Rgb8)
        .unwrap();
    let mut lossless = Vec::new();
    WebPEncoder::new_lossless(&mut lossless)
        .encode(&rgb, width, height, ExtendedColorType::Rgb8)
        .unwrap();
    let progressive = Jpeg::noisy(width as usize, height as usize, &[(1, 1); 3], &mut random);
    let gray: Vec<u8> = rgb[..pixels].iter().flat_map(|&v| [v; 3]).collect();
    let gray = Png::new(width, height, RGB, 8, gray).with(b"eXIf", &tiff(false, Some(6), None));
    let rotated = Png::new(width, height, RGB, 8, rgb).with(b"eXIf", &tiff(false, Some(6), None));
    let deep = Png::new(width, height, RGBA, 16, vec![0x55; pixels * 8]);
    let decoded = 3 * pixels;
    for (name, bytes, image_memory) in [
        // La segunda imagen del giro se reserva sin el archivo.
        ("PNG girado", rotated.bytes(), decoded),
        // Pasa a un canal en el mismo búfer.
        ("PNG RGB gris girado", gray.bytes(), decoded),
        ("PNG de 16 bits", deep.bytes(), decoded),
        ("JPEG", standard, decoded),
        // Dos bytes por coeficiente y un bit por cada uno, dos veces: en la
        // comprobación, que ya ha terminado, y en el decodificador.
        (
            "JPEG progresivo",
            progressive.progressive(COLOR_PASSES),
            decoded + 2 * decoded + decoded / 8,
        ),
        // `image-webp` decodifica siempre con transparencia.
        ("WEBP", lossless, decoded + 4 * pixels),
    ] {
        let (result, peak) = measure(folder.path(), &bytes);
        assert!(result.is_ok(), "{name}: {result:?}");
        let expected = bytes.len() + image_memory;
        assert!(
            peak < expected + MIB / 2,
            "{name}: {peak} bytes y se esperaban unos {expected}"
        );
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pdf_memory(folder.path());
}

/// Lo que reserva Musubi al leer un PDF. PDFium usa su propio asignador, que
/// aquí no se ve. De lo suyo solo se acota la imagen decodificada, con el
/// tamaño de su cabecera o el que declara el PDF.
#[cfg(all(windows, target_arch = "x86_64"))]
fn pdf_memory(folder: &Path) {
    use pdf_testing::*;

    let gray = |side: usize, data| image(side, side, "DeviceGray", 8, data);
    let (width, height) = (1_000, 1_500);
    let rgb = Random(2).bytes(width * height * 3);
    let pixels = width * height;
    let vector = "0 0 9 9 re f";
    let cases = [
        // La imagen decodificada y el render con el que se compara.
        (
            "nativa en gris",
            Page::covered(
                48.0,
                72.0,
                image(width, height, "DeviceGray", 8, rgb[..pixels].to_vec()),
            ),
            None,
            2 * pixels,
        ),
        (
            "nativa en color",
            Page::covered(48.0, 72.0, image(width, height, "DeviceRGB", 8, rgb)),
            None,
            6 * pixels,
        ),
        // 300 DPI: 1 000×1 500 píxeles en color, que al final pasan a gris.
        (
            "vectorial",
            Page::new(240.0, 360.0, vector),
            None,
            4 * pixels,
        ),
        // A la resolución de la imagen, la página entera ocuparía 1 GB. Toca
        // dos lados de la página y deja margen en los otros dos.
        (
            "imagen pequeña abajo a la derecha",
            Page::new(240.0, 360.0, "q 9 0 0 9 231 0 cm /I Do Q")
                .with_image(gray(1_000, vec![0; 1_000_000])),
            None,
            4 * pixels,
        ),
        (
            "imagen pequeña arriba a la izquierda",
            Page::new(240.0, 360.0, "q 9 0 0 9 0 351 cm /I Do Q")
                .with_image(gray(1_000, vec![0; 1_000_000])),
            None,
            4 * pixels,
        ),
        (
            "imagen enorme",
            Page::covered(72.0, 72.0, gray(60_000, vec![0])),
            Some(PageFailure::TooLarge),
            0,
        ),
        (
            "página enorme",
            Page::new(1e30, 1e30, vector),
            Some(PageFailure::TooLarge),
            0,
        ),
    ];
    let expected = cases
        .each_ref()
        .map(|(name, _, failure, bytes)| (*name, *failure, *bytes));
    let path = folder.join("chapter.pdf");
    fs::write(&path, Pdf::of(cases.map(|(_, page, ..)| page)).bytes()).unwrap();
    let ingestor = LocalIngestor::with_pdfium(library());
    let (pages, opening) = load_all(&ingestor, IngestSource::Pdf(path));
    // El bloque con el que se calcula la huella.
    assert!(opening < MIB + MIB / 2, "apertura: {opening} bytes");
    for ((result, peak), (name, failure, bytes)) in pages.into_iter().zip(expected) {
        assert_eq!(result.err(), failure, "{name}");
        assert!(
            peak < bytes + MIB / 2,
            "{name}: {peak} bytes y se esperaban unos {bytes}"
        );
    }
}
