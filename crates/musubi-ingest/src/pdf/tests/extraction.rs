//! Qué páginas se extraen a su resolución nativa y con qué píxeles.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use lopdf::{Object, StringFormat};

use super::*;
use crate::testing::{
    COLOR_PASSES, Jpeg, SRGB_COLORANTS, position, rgb_profile, rotated_profile, srgb_curve,
    zlib_stored,
};

/// Un objeto fuera de la página: no se ve, pero obliga a renderizar.
const OUTSIDE: &str = "-50 -50 1 1 re f";

fn indexed(palette: &[[u8; 3]]) -> Object {
    let palette = Object::String(palette.concat(), StringFormat::Hexadecimal);
    vec!["Indexed".into(), "DeviceRGB".into(), 1.into(), palette].into()
}

#[test]
fn pixels_are_the_ones_of_the_image() {
    let gray = noise(20 * 30);
    let color = noise(20 * 30 * 3);
    // Tres bytes por fila de 20 píxeles, con el primer bit a la izquierda.
    let bits = noise(3 * 30);
    let bit = |x: usize, y: usize| usize::from(bits[y * 3 + x / 8] >> (7 - x % 8) & 1);
    let each_bit = |values: [[u8; 3]; 2]| -> Vec<u8> {
        (0..30)
            .flat_map(|y| (0..20).map(move |x| (x, y)))
            .flat_map(|(x, y)| values[bit(x, y)])
            .collect()
    };
    let one_channel = |rgb: Vec<u8>| rgb.chunks(3).map(|pixel| pixel[0]).collect::<Vec<_>>();
    let palette = [[200, 10, 60], [3, 250, 128]];
    let mut inverted = image(20, 30, "DeviceGray", 8, gray.clone());
    inverted.dict.set("Decode", vec![1.into(), 0.into()]);
    let gray_as_color = gray.iter().flat_map(|&value| [value; 3]).collect();

    let cases = [
        (
            "gris",
            image(20, 30, "DeviceGray", 8, gray.clone()),
            PixelFormat::Gray8,
            gray.clone(),
        ),
        (
            "RGB",
            image(20, 30, "DeviceRGB", 8, color.clone()),
            PixelFormat::Rgb8,
            color,
        ),
        (
            "RGB sin color",
            image(20, 30, "DeviceRGB", 8, gray_as_color),
            PixelFormat::Gray8,
            gray.clone(),
        ),
        (
            "1 bit",
            image(20, 30, "DeviceGray", 1, bits.clone()),
            PixelFormat::Gray8,
            one_channel(each_bit([[0; 3], [255; 3]])),
        ),
        (
            "indexada",
            image(20, 30, indexed(&palette), 1, bits.clone()),
            PixelFormat::Rgb8,
            each_bit(palette),
        ),
        (
            "Decode invertido",
            inverted,
            PixelFormat::Gray8,
            gray.iter().map(|value| 255 - value).collect(),
        ),
    ];
    let names = cases.each_ref().map(|(name, ..)| *name);
    let expected = cases
        .each_ref()
        .map(|(_, _, format, data)| (*format, data.clone()));
    let source = open(Pdf::of(
        cases.map(|(_, image, ..)| Page::covered(10.0, 15.0, image)),
    ));
    for (index, (format, data)) in expected.iter().enumerate() {
        let name = names[index];
        let page = source.load(index).unwrap();
        assert_eq!(page.pdf.unwrap().extraction, NATIVE, "{name}");
        assert_eq!(pixels(&page), (20, 30, *format, data.as_slice()), "{name}");
        assert_eq!(physical(&page), [10.0, 15.0], "{name}");
    }
}

/// PDFium convierte estos espacios de color. Se comprueba con valores
/// conocidos y contra el render de la misma página.
#[test]
fn icc_and_cmyk_images_show_their_color() {
    let icc = |pdf: &mut Pdf, profile: Vec<u8>, data: Vec<u8>| {
        let profile = Stream::new(dictionary! { "N" => 3 }, profile);
        let profile = pdf.add(profile);
        image(2, 1, vec!["ICCBased".into(), profile.into()], 8, data)
    };
    let mut pdf = Pdf::new();
    let rotated = icc(&mut pdf, rotated_profile(), vec![200, 40, 90, 10, 220, 130]);
    let neutral = icc(
        &mut pdf,
        rgb_profile(SRGB_COLORANTS, &srgb_curve()),
        vec![37, 37, 37, 201, 201, 201],
    );
    let cmyk = image(2, 1, "DeviceCMYK", 8, vec![0, 0, 0, 0, 0, 255, 255, 0]);
    for image in [rotated, neutral, cmyk] {
        let page = Page::covered(2.0, 1.0, image.clone());
        pdf.push(page);
        pdf.push(Page::covered(2.0, 1.0, image).after(OUTSIDE));
    }
    let source = open_at(pdf, 72);
    // Cada valor admite la diferencia entre conversiones de color.
    for (index, expected, tolerance) in [
        (0, vec![90, 200, 40, 130, 10, 220], 2),
        (1, vec![37, 201], 1),
        (2, vec![255, 255, 255, 237, 28, 36], 20),
    ] {
        let native = source.load(2 * index).unwrap();
        let rendered = source.load(2 * index + 1).unwrap();
        assert_eq!(native.pdf.unwrap().extraction, NATIVE, "{index}");
        assert_eq!(rendered.pdf.unwrap().extraction, RENDERED, "{index}");
        assert_eq!(native.image, rendered.image, "{index}");
        let data = pixels(&native).3;
        assert_eq!(data.len(), expected.len(), "{index}: {data:?}");
        let is_near = data
            .iter()
            .zip(&expected)
            .all(|(actual, &expected)| actual.abs_diff(expected) <= tolerance);
        assert!(is_near, "{index}: {data:?}");
    }
}

/// Los ocho giros y volteos de la matriz con los cuatro de la página, y con
/// recorte. Se comparan con el render de PDFium al mismo tamaño.
#[test]
fn every_orientation_matches_the_visible_page() {
    // Una imagen de 40×60 que ocupa 20×30 puntos: 144 DPI.
    let matrices = [
        ("20 0 0 30 0 0", false),
        ("-20 0 0 30 20 0", false),
        ("20 0 0 -30 0 30", false),
        ("-20 0 0 -30 20 30", false),
        ("0 30 -20 0 20 0", true),
        ("0 -30 20 0 0 30", true),
        ("0 30 20 0 0 0", true),
        ("0 -30 -20 0 20 30", true),
    ];
    let mut pdf = Pdf::new();
    let mut names = Vec::new();
    for (matrix, swaps) in matrices {
        let (width, height) = if swaps { (60, 40) } else { (40, 60) };
        let image = image(width, height, "DeviceGray", 8, noise(2_400));
        let image = pdf.add(image);
        for rotation in [0, 90, 180, 270] {
            for crop in [None, Some([5.0, 2.0, 17.0, 29.0])] {
                let page = || {
                    let page = Page::new(20.0, 30.0, format!("q {matrix} cm /I Do Q"))
                        .with_image(image)
                        .with("Rotate", rotation);
                    match crop {
                        Some(crop) => page.with("CropBox", numbers(&crop)),
                        None => page,
                    }
                };
                pdf.push(page());
                pdf.push(page().after(OUTSIDE));
                names.push(format!("{matrix}, {rotation}, {crop:?}"));
            }
        }
    }
    let source = open_at(pdf, 144);
    for (index, name) in names.iter().enumerate() {
        let native = source.load(2 * index).unwrap();
        let rendered = source.load(2 * index + 1).unwrap();
        assert_eq!(native.pdf.unwrap().extraction, NATIVE, "{name}");
        assert_eq!(rendered.pdf.unwrap().extraction, RENDERED, "{name}");
        assert_eq!(native.image, rendered.image, "{name}");
        assert_eq!(native.physical, rendered.physical, "{name}");
    }
}

/// Valores escritos a mano, por si el render y la extracción se equivocaran
/// igual. La imagen es `1 2 3 / 4 5 6`.
#[test]
fn a_quarter_turn_is_clockwise() {
    let page = |rotation| {
        let image = image(3, 2, "DeviceGray", 8, vec![1, 2, 3, 4, 5, 6]);
        Page::covered(3.0, 2.0, image).with("Rotate", rotation)
    };
    let source = open(Pdf::of([0, 90, 180, 270].map(page)));
    for (index, expected) in [
        (3, 2, [1, 2, 3, 4, 5, 6]),
        (2, 3, [4, 1, 5, 2, 6, 3]),
        (3, 2, [6, 5, 4, 3, 2, 1]),
        (2, 3, [3, 6, 2, 5, 1, 4]),
    ]
    .iter()
    .enumerate()
    {
        let page = source.load(index).unwrap();
        let (width, height, data) = expected;
        assert_eq!(
            pixels(&page),
            (*width, *height, PixelFormat::Gray8, data.as_slice())
        );
        assert_eq!(physical(&page), [*width as f32, *height as f32]);
    }
}

#[test]
fn a_crop_takes_the_nearest_pixels() {
    let data = noise(100 * 100);
    let image = image(100, 100, "DeviceGray", 8, data.clone());
    let page =
        Page::covered(100.0, 100.0, image).with("CropBox", numbers(&[10.3, 20.4, 60.6, 80.2]));
    let bytes = Pdf::of([page]).bytes();
    let page = try_open(&bytes, 300).unwrap().load(0).unwrap();
    // De la columna 10 a la 61 y de la fila 100 - 80,2 ≈ 20 a la 80.
    let expected: Vec<u8> = (20..80)
        .flat_map(|y| &data[y * 100 + 10..y * 100 + 61])
        .copied()
        .collect();
    assert_eq!(page.pdf.unwrap().extraction, NATIVE);
    assert_eq!(
        pixels(&page),
        (51, 60, PixelFormat::Gray8, expected.as_slice())
    );
    let [width, height] = physical(&page);
    assert!((width - 50.3).abs() < 1e-3 && (height - 59.8).abs() < 1e-3);

    // Son los mismos si no cabe para compararla.
    let limits = Limits {
        image: 100 * 100,
        ..LIMITS
    };
    let source = open_reader(std::io::Cursor::new(bytes), 300, limits).unwrap();
    let page = source.load(&source.pages()[0]).unwrap();
    assert_eq!(page.pdf.unwrap().extraction, RENDERED);
    assert_eq!(pixels(&page).3, expected.as_slice());
}

/// Medidas reales con decimales: el redondeo no puede obligar a renderizar.
#[test]
fn fractional_page_sizes_keep_the_native_resolution() {
    let sizes = [
        (595.28, 841.89, 1240, 1754),
        (595.2756, 841.8898, 1654, 2339),
        (419.53, 595.28, 874, 1240),
        (362.835, 515.906, 756, 1075),
        (0.7, 900.4, 3, 3751),
        (690.0, 28_000.0, 100, 4_058),
    ];
    let page = |(width, height, columns, rows)| {
        let image = image(columns, rows, "DeviceGray", 8, noise(columns * rows));
        // El dibujo no llega al borde por menos de medio píxel.
        Page::new(width, height, covering(width * 0.9999, height * 1.0001)).with_image(image)
    };
    let source = open(Pdf::of(sizes.map(page)));
    for (index, (_, _, columns, rows)) in sizes.into_iter().enumerate() {
        let page = source.load(index).unwrap();
        assert_eq!(page.pdf.unwrap().extraction, NATIVE, "{index}");
        assert_eq!(pixels(&page).3, noise(columns * rows), "{index}");
    }
}

#[test]
fn only_an_image_that_reproduces_the_page_is_extracted() {
    let gray = || image(20, 30, "DeviceGray", 8, noise(600));
    let page = || Page::covered(20.0, 30.0, gray());
    let state = |entries| {
        page()
            .with_resource("ExtGState", dictionary! { "G" => entries })
            .before("/G gs")
    };
    let mut keyed = image(20, 30, "DeviceRGB", 8, noise(1_800));
    keyed
        .dict
        .set("Mask", [0, 255, 0, 100, 0, 255].map(Object::from).to_vec());
    let mut stencil = image(20, 30, "DeviceGray", 1, noise(90));
    stencil.dict.remove(b"ColorSpace");
    stencil.dict.set("ImageMask", true);

    let mut pdf = Pdf::new();
    let mask = |pdf: &mut Pdf, data| {
        let mask = pdf.add(image(20, 30, "DeviceGray", 8, data));
        let mut masked = gray();
        masked.dict.set("SMask", mask);
        Page::covered(20.0, 30.0, masked)
    };
    let translucent = mask(&mut pdf, vec![128; 600]);
    let opaque = mask(&mut pdf, vec![255; 600]);
    let layer = pdf.add(dictionary! { "Type" => "OCG", "Name" => "capa" });
    pdf.catalog.set(
        "OCProperties",
        dictionary! {
            "OCGs" => vec![layer.into()],
            "D" => dictionary! { "OFF" => vec![layer.into()] },
        },
    );
    let mut hidden = gray();
    hidden.dict.set("OC", layer);

    let cases = [
        ("imagen sola", page(), NATIVE),
        (
            "OCR invisible",
            page().before("BT 3 Tr /F 9 Tf 1 9 Td (texto) Tj ET"),
            NATIVE,
        ),
        (
            "recorte que no quita nada",
            page().before("0 0 20 30 re W n"),
            NATIVE,
        ),
        ("máscara opaca", opaque, NATIVE),
        (
            "imagen con sangrado",
            Page::new(20.0, 30.0, "q 40 0 0 60 -10 -15 cm /I Do Q").with_image(gray()),
            NATIVE,
        ),
        (
            "dos imágenes",
            page().after("q 5 0 0 5 1 1 cm /I Do Q"),
            RENDERED,
        ),
        (
            "texto",
            page().after("BT /F 9 Tf 1 9 Td (texto) Tj ET"),
            RENDERED,
        ),
        // No cambia ningún píxel de una imagen de 2×3, pero se ve.
        (
            "texto menor que un píxel",
            Page::covered(20.0, 30.0, image(2, 3, "DeviceGray", 8, vec![255; 6]))
                .after("BT /F 1 Tf 3 3 Td (.) Tj ET"),
            RENDERED,
        ),
        ("vector", page().after("1 1 5 5 re f"), RENDERED),
        (
            "transparencia",
            state(dictionary! { "ca" => 0.5 }),
            RENDERED,
        ),
        (
            "mezcla",
            state(dictionary! { "BM" => "Multiply" }),
            RENDERED,
        ),
        ("máscara", translucent, RENDERED),
        ("color clave", Page::covered(20.0, 30.0, keyed), RENDERED),
        ("plantilla", Page::covered(20.0, 30.0, stencil), RENDERED),
        ("recorte", page().before("2 2 9 9 re W n"), RENDERED),
        (
            "margen",
            Page::new(20.0, 30.0, "q 18 0 0 28 1 1 cm /I Do Q").with_image(gray()),
            RENDERED,
        ),
        (
            "inclinada",
            Page::new(20.0, 30.0, "q 40 4 -4 60 -8 -10 cm /I Do Q").with_image(gray()),
            RENDERED,
        ),
        ("capa oculta", Page::covered(20.0, 30.0, hidden), RENDERED),
        ("sin contenido", Page::new(20.0, 30.0, ""), RENDERED),
    ];
    let mut expected = Vec::new();
    for (name, page, extraction) in cases {
        pdf.push(page);
        expected.push((name, extraction));
    }
    let source = open_at(pdf, 72);
    for (index, &(name, extraction)) in expected.iter().enumerate() {
        assert_eq!(source.info(index).extraction, extraction, "{name}");
        let page = source.load(index).unwrap();
        match name {
            // Mitad de la imagen y mitad de blanco.
            "transparencia" | "máscara" => {
                for (&actual, value) in pixels(&page).3.iter().zip(noise(600)) {
                    assert!(actual.abs_diff(value / 2 + 127) <= 2, "{name}");
                }
            }
            "capa oculta" | "sin contenido" => {
                assert!(pixels(&page).3.iter().all(|&value| value == 255), "{name}");
            }
            "recorte que no quita nada" | "máscara opaca" => {
                assert_eq!(pixels(&page).3, noise(600), "{name}");
            }
            _ => {}
        }
    }
}

pub(super) fn jpeg2000() -> Vec<u8> {
    (0..JPEG2000.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&JPEG2000[at..at + 2], 16).unwrap())
        .collect()
}

/// Imagen gris de 12×8 sin pérdida, con OpenJPEG. El píxel `i` vale
/// `(37 · i + 11) mod 256`.
const JPEG2000: &str = "ff4fff51002900000000000c0000000800000000000000000000000c0000000800000000\
    000000000001070101ff52000c00000001000004040001ff5c00044040ff640025000143726561746564206279204f\
    70656e4a5045472076657273696f6e20322e352e34ff90000a0000000000750001ff93cfb5901020d0ce79b2774444\
    443519ba2c8a93ba5c60720b35e797ae00a02c6a6dd2f21526277b76081c8b32b088dfca6649b4ba424162ac9e07a2\
    70730bc8fbaed3b3bba0a24a4f847bfc926a634e4f9ee3e521db89c846fb6087eeee6bb24e20361b0d86c35fffd9";

#[test]
fn jpeg_2000_images_are_bounded_by_their_own_header() {
    let file = jpeg2000();
    // El PDF declara siempre el tamaño correcto.
    let page = |file: Vec<u8>| {
        let mut image = image(12, 8, "DeviceGray", 8, file);
        image.dict.set("Filter", "JPXDecode");
        Page::covered(12.0, 8.0, image)
    };
    let mut enormous = file.clone();
    enormous[8..16].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
    let mut without_size = file.clone();
    without_size[3] = 0x52;
    // Cabe entre las incrustadas, pero no se extrae, y sus datos no llegan.
    let mut large = file.clone();
    large[8..16].copy_from_slice(&[0, 0, 0x30, 0, 0, 0, 0x30, 0]);
    // La cabecera está bien, pero no quedan datos que decodificar.
    let without_data = file[..60].to_vec();
    let cut = |percent: usize| page(file[..file.len() * percent / 100].to_vec());
    let source = open(Pdf::of([
        page(file.clone()),
        page(file.clone()).after("1 1 1 1 re f"),
        page(enormous.clone()),
        page(enormous).after("1 1 1 1 re f"),
        page(without_size),
        page(without_data.clone()),
        page(without_data).after("1 1 1 1 re f"),
        page(large[..60].to_vec()),
        cut(50),
        cut(95),
    ]));
    let native = source.load(0).unwrap();
    let expected: Vec<u8> = (0..96).map(|i: u32| (i * 37 + 11) as u8).collect();
    assert_eq!(native.pdf.unwrap().extraction, NATIVE);
    assert_eq!(pixels(&native), (12, 8, PixelFormat::Gray8, &*expected));
    assert_eq!(source.info(1).extraction, RENDERED);
    for (index, failure) in [
        (2, PageFailure::TooLarge),
        (3, PageFailure::TooLarge),
        (4, DAMAGED),
        (5, DAMAGED),
        (6, DAMAGED),
        (7, DAMAGED),
        (8, DAMAGED),
        (9, DAMAGED),
    ] {
        assert_eq!(source.load(index).err(), Some(failure), "{index}");
    }
}

/// Archivo JP2 con los datos en `jp2c`, después de otras cajas.
fn jp2(boxes: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut file = b"\0\0\0\x0CjP  \r\n\x87\n".to_vec();
    for (kind, data) in boxes {
        file.extend_from_slice(&(data.len() as u32 + 8).to_be_bytes());
        file.extend_from_slice(*kind);
        file.extend_from_slice(data);
    }
    file
}

/// Una caja anterior puede llevar una cabecera falsa, y PDFium no la lee.
#[test]
fn the_size_of_a_jpeg_2000_is_the_one_of_its_data() {
    let small = jpeg2000();
    let mut enormous = small.clone();
    enormous[8..16].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
    // Cabecera de imagen (alto, ancho, componentes, bits y compresión) y color.
    let header = [
        22_u32.to_be_bytes().as_slice(),
        b"ihdr",
        &[0, 0, 0, 8, 0, 0, 0, 12, 0, 1, 7, 7, 0, 0],
        &15_u32.to_be_bytes(),
        b"colr",
        &[1, 0, 0, 0, 0, 0, 17],
    ]
    .concat();
    let file = |fake: &[u8], data: &[u8]| {
        jp2(&[
            (b"ftyp", b"jp2 \0\0\0\0jp2 "),
            (b"free", fake),
            (b"jp2h", &header),
            (b"jp2c", data),
        ])
    };
    // Sin longitud, la última caja llega hasta el final.
    let to_the_end = |data: &[u8]| {
        let mut file = file(&enormous, data);
        let length = file.len() - data.len() - 8;
        file[length..length + 4].fill(0);
        file
    };
    // La longitud de una caja va detrás de su tipo, en ocho bytes.
    let extended = |kind: &[u8; 4], fake: &[u8], data: &[u8]| {
        let mut file = file(fake, data);
        let start = position(&file, kind) - 4;
        file[start..start + 4].copy_from_slice(&1_u32.to_be_bytes());
        let content = if kind == b"jp2c" { data } else { fake };
        let length = (content.len() as u64 + 16).to_be_bytes();
        file.splice(start + 8..start + 8, length);
        file
    };
    // Lo que hay dentro de una caja que llega hasta el final no son más cajas.
    let mut hidden = jp2(&[(b"free", &jp2(&[(b"jp2c", &enormous)])[12..])]);
    hidden[12..16].fill(0);
    let page = |file: Vec<u8>| {
        let mut image = image(12, 8, "DeviceGray", 8, file);
        image.dict.set("Filter", "JPXDecode");
        Page::covered(12.0, 8.0, image)
    };
    let source = open(Pdf::of([
        page(file(&enormous, &small)),
        page(file(&small, &enormous)),
        page(small[2..].to_vec()),
        page(to_the_end(&small)),
        page(to_the_end(&enormous)),
        page(extended(b"free", &enormous, &small)),
        page(extended(b"free", &small, &enormous)),
        page(hidden),
        page(extended(b"jp2c", &enormous, &small)),
        page(extended(b"jp2c", &small, &enormous)),
    ]));
    let expected: Vec<u8> = (0..96).map(|i: u32| (i * 37 + 11) as u8).collect();
    for index in [0, 3, 5, 8] {
        assert_eq!(pixels(&source.load(index).unwrap()).3, expected, "{index}");
    }
    for index in [1, 4, 6, 9] {
        assert_eq!(source.load(index), Err(PageFailure::TooLarge), "{index}");
    }
    for index in [2, 7] {
        assert_eq!(source.load(index), Err(DAMAGED), "{index}");
    }
}

/// PDFium usa el tamaño del archivo JPEG, sea cual sea el que declara el PDF, y
/// rellena sin avisar lo que falta.
#[test]
fn embedded_jpegs_are_checked_by_their_content() {
    let mut random = Random(3);
    let noisy = Jpeg::noisy(40, 60, &[(1, 1); 3], &mut random);
    let rgb = noisy.sequential();
    let cmyk = Jpeg::noisy(40, 60, &[(1, 1); 4], &mut random).sequential();
    let cut = |file: &[u8]| file[..file.len() / 2].to_vec();
    let resized = |file: &[u8], width: u16, height: u16| {
        let mut file = file.to_vec();
        let at = position(&file, &[0xFF, 0xC0]).min(position(&file, &[0xFF, 0xC4]) - 19);
        file[at + 5..at + 7].copy_from_slice(&height.to_be_bytes());
        file[at + 7..at + 9].copy_from_slice(&width.to_be_bytes());
        file
    };
    // Proceso y precisión que no se pueden comprobar: PDFium los deja en negro.
    let variant = |marker: u8, precision: u8| {
        let mut file = rgb.clone();
        let at = position(&file, &[0xFF, 0xC0]);
        file[at + 1] = marker;
        file[at + 4] = precision;
        file
    };
    let without_end = rgb[..rgb.len() - 2].to_vec();

    let ok = Ok(NATIVE);
    let too_large = Err(PageFailure::TooLarge);
    let cases = [
        ("completo", "DeviceRGB", (40, 60), rgb.clone(), ok),
        ("declara menos", "DeviceRGB", (10, 10), rgb.clone(), ok),
        ("declara más", "DeviceRGB", (90, 90), rgb.clone(), ok),
        ("CMYK", "DeviceCMYK", (40, 60), cmyk.clone(), ok),
        (
            "CMYK cortado",
            "DeviceCMYK",
            (40, 60),
            cut(&cmyk),
            Err(DAMAGED),
        ),
        (
            "enorme",
            "DeviceRGB",
            (10, 10),
            resized(&rgb, 20_000, 20_000),
            too_large,
        ),
        // 147 MB en color: más que una página y menos que una incrustada.
        (
            "grande y cortado",
            "DeviceRGB",
            (40, 60),
            resized(&rgb, 7_000, 7_000),
            Err(DAMAGED),
        ),
        (
            "grande y cortado en CMYK",
            "DeviceCMYK",
            (40, 60),
            resized(&cmyk, 7_000, 7_000),
            Err(DAMAGED),
        ),
        (
            "aritmético",
            "DeviceRGB",
            (40, 60),
            variant(0xC9, 8),
            Err(UNSUPPORTED),
        ),
        (
            "aritmético progresivo",
            "DeviceRGB",
            (40, 60),
            variant(0xCA, 8),
            Err(UNSUPPORTED),
        ),
        (
            "12 bits",
            "DeviceRGB",
            (40, 60),
            variant(0xC1, 12),
            Err(UNSUPPORTED),
        ),
        (
            "sin pérdida",
            "DeviceRGB",
            (40, 60),
            variant(0xC3, 8),
            Err(UNSUPPORTED),
        ),
        (
            "byte antes",
            "DeviceRGB",
            (40, 60),
            [b"\n", rgb.as_slice()].concat(),
            ok,
        ),
        // PDFium escribe el final sobre los dos últimos bytes.
        (
            "relleno sin final",
            "DeviceRGB",
            (40, 60),
            [&without_end, b"\r\n".as_slice()].concat(),
            ok,
        ),
        (
            "sin final",
            "DeviceRGB",
            (40, 60),
            without_end,
            Err(DAMAGED),
        ),
        ("vacío", "DeviceRGB", (40, 60), Vec::new(), Err(DAMAGED)),
    ];
    let mut pdf = Pdf::new();
    let mut expected = Vec::new();
    for (name, space, (width, height), file, result) in cases {
        pdf.push(Page::covered(
            20.0,
            30.0,
            jpeg_image(width, height, space, file),
        ));
        expected.push((name, result));
    }
    let source = open(pdf);
    let complete = source.load(0).unwrap();
    for (index, (name, result)) in expected.into_iter().enumerate() {
        let page = source.load(index);
        let extraction = page.as_ref().map(|page| page.pdf.unwrap().extraction);
        assert_eq!(extraction, result.as_ref().copied(), "{name}");
        if let Ok(page) = page
            && name != "CMYK"
        {
            assert_eq!(page.image, complete.image, "{name}");
        }
    }
}

/// Un JPEG que retiene más coeficientes de los que admite el límite.
#[test]
fn the_coefficients_of_an_embedded_jpeg_are_bounded() {
    let mut random = Random(5);
    let jpeg = Jpeg::noisy(80, 80, &[(1, 1); 3], &mut random);
    // PDFium usa dos bytes por coeficiente, y se admite el doble del límite.
    let coefficients = 80 * 80 * 3 * 2;
    for file in [jpeg.progressive(COLOR_PASSES), jpeg.separate()] {
        for (limit, is_ok) in [(coefficients / 2, true), (coefficients / 2 - 1, false)] {
            let page = Page::covered(20.0, 20.0, jpeg_image(80, 80, "DeviceRGB", file.clone()));
            let limits = Limits {
                coefficients: limit,
                ..LIMITS
            };
            let source =
                open_reader(std::io::Cursor::new(Pdf::of([page]).bytes()), 300, limits).unwrap();
            let result = source.load(&source.pages()[0]).map(drop);
            let too_large = IngestError::Page {
                index: 0,
                failure: PageFailure::TooLarge,
            };
            assert_eq!(result, if is_ok { Ok(()) } else { Err(too_large) });
        }
    }
}

/// Los filtros anteriores al de la imagen no evitan ningún control.
#[test]
fn images_behind_other_filters_are_checked_too() {
    let jpeg = Jpeg::noisy(40, 60, &[(1, 1); 3], &mut Random(3)).sequential();
    let cut = jpeg[..jpeg.len() / 2].to_vec();
    let hex = |data: &[u8]| {
        let digits: String = data.iter().map(|byte| format!("{byte:02X}\n")).collect();
        (digits + ">").into_bytes()
    };
    let jpx = |side: u8| {
        let mut file = jpeg2000();
        file[9] = side;
        file[13] = side;
        file
    };
    let ok = Ok(NATIVE);
    let cases = [
        (vec!["FlateDecode", "DCTDecode"], zlib_stored(&jpeg), ok),
        (vec!["Fl", "DCT"], zlib_stored(&jpeg), ok),
        (vec!["DCT"], jpeg.clone(), ok),
        (vec!["ASCIIHexDecode", "DCTDecode"], hex(&jpeg), ok),
        (vec!["AHx", "Fl", "DCT"], hex(&zlib_stored(&jpeg)), ok),
        (vec!["ASCII85Decode", "DCTDecode"], ascii85(&jpeg), ok),
        (vec!["A85", "Fl", "DCT"], ascii85(&zlib_stored(&jpeg)), ok),
        (vec!["ASCIIHexDecode", "JPXDecode"], hex(&jpx(0)), ok),
        (vec!["DCT"], cut.clone(), Err(DAMAGED)),
        (
            vec!["FlateDecode", "DCTDecode"],
            zlib_stored(&cut),
            Err(DAMAGED),
        ),
        (
            vec!["ASCII85Decode", "DCTDecode"],
            ascii85(&cut),
            Err(DAMAGED),
        ),
        (
            vec!["ASCIIHexDecode", "JPXDecode"],
            hex(&jpx(1)),
            Err(PageFailure::TooLarge),
        ),
        (
            vec!["RunLengthDecode", "DCTDecode"],
            jpeg.clone(),
            Err(UNSUPPORTED),
        ),
        (vec!["DCTDecode", "FlateDecode"], jpeg.clone(), Err(DAMAGED)),
        // Podría llevar un predictor, y no se sabría qué lee PDFium.
        (
            vec!["FlateDecode", "JPXDecode"],
            zlib_stored(&jpx(0)),
            Err(UNSUPPORTED),
        ),
    ];
    let mut pdf = Pdf::new();
    let mut expected = Vec::new();
    for (filters, data, result) in cases {
        let (width, height) = if filters.contains(&"JPXDecode") {
            (12, 8)
        } else {
            (40, 60)
        };
        let space = if width == 12 {
            "DeviceGray"
        } else {
            "DeviceRGB"
        };
        let mut image = image(width, height, space, 8, data);
        let names: Vec<Object> = filters.iter().map(|&name| name.into()).collect();
        image.dict.set("Filter", names);
        pdf.push(Page::covered(width as f64, height as f64, image));
        expected.push((filters, result));
    }
    let source = open(pdf);
    for (index, (filters, result)) in expected.into_iter().enumerate() {
        let extraction = source.load(index).map(|page| page.pdf.unwrap().extraction);
        assert_eq!(extraction, result, "{index} {filters:?}");
    }
    // Lo descomprimido también tiene límite, y se deja de leer al superarlo.
    let filled = [jpeg.as_slice(), &[0; 100_000]].concat();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&filled).unwrap();
    let compressed = encoder.finish().unwrap();
    assert!(compressed.len() < 2 * jpeg.len());
    for (filters, data, largest) in [
        (vec!["FlateDecode", "DCTDecode"], compressed, filled.len()),
        (vec!["DCTDecode"], jpeg.clone(), jpeg.len()),
    ] {
        let mut image = image(40, 60, "DeviceRGB", 8, data);
        let names: Vec<Object> = filters.into_iter().map(Object::from).collect();
        image.dict.set("Filter", names);
        let pdf = Pdf::of([Page::covered(20.0, 30.0, image)]).bytes();
        for (file, is_ok) in [(largest, true), (largest - 1, false)] {
            let limits = Limits { file, ..LIMITS };
            let source = open_reader(std::io::Cursor::new(pdf.clone()), 300, limits).unwrap();
            assert_eq!(source.load(&source.pages()[0]).is_ok(), is_ok, "{largest}");
        }
    }
}

/// Con un predictor, PDFium lee otro archivo: el primer byte de cada fila es el
/// tipo de esa fila y no forma parte de los datos.
#[test]
fn a_jpeg_hidden_by_a_predictor_is_not_imported() {
    let mut random = Random(3);
    let shown = Jpeg::noisy(40, 60, &[(1, 1); 3], &mut random).sequential();
    let hidden = Jpeg::noisy(80, 120, &[(1, 1); 3], &mut random).sequential();
    let page = |hidden: &[u8]| {
        // Sin deshacerlo se lee `shown`, que está en la primera fila. El inicio
        // de `hidden` está en la segunda.
        let row = shown.len().max(hidden.len()) + 1;
        let mut data = shown.clone();
        data.resize(row, 0);
        data.push(0);
        data.extend_from_slice(hidden);
        data.resize(2 * row, 0);
        let mut image = jpeg_image(40, 60, "DeviceRGB", zlib_stored(&data));
        image
            .dict
            .set("Filter", vec!["FlateDecode".into(), "DCTDecode".into()]);
        let predictor = dictionary! {
            "Predictor" => 15, "Columns" => row as i64 - 1,
            "Colors" => 1, "BitsPerComponent" => 8,
        };
        image
            .dict
            .set("DecodeParms", vec![predictor.into(), Object::Null]);
        Page::covered(20.0, 30.0, image)
    };
    let source = open(Pdf::of([page(&hidden), page(b"sin imagen")]));
    assert_eq!(source.load(0), Err(DAMAGED));
    assert_eq!(source.load(1), Err(DAMAGED));
}

/// El color de un JPEG CMYK, que PDFium convierte de forma aproximada.
#[test]
fn an_embedded_cmyk_jpeg_shows_its_color() {
    // Cian, magenta, amarillo y negro, y el color aproximado en pantalla.
    let cases = [
        ([0, 0, 0, 0], [255, 255, 255]),
        ([0, 255, 255, 0], [237, 28, 36]),
        ([255, 0, 0, 0], [0, 174, 239]),
        ([0, 0, 0, 255], [35, 31, 32]),
    ];
    let source = open(Pdf::of(cases.map(|(ink, _)| {
        let file = Jpeg::flat(40, 60, 4, |plane, _, _| ink[plane]).sequential();
        Page::covered(20.0, 30.0, jpeg_image(40, 60, "DeviceCMYK", file))
    })));
    for (index, (ink, color)) in cases.into_iter().enumerate() {
        let page = source.load(index).unwrap();
        let (_, _, format, data) = pixels(&page);
        let channels = if format == PixelFormat::Gray8 { 1 } else { 3 };
        for pixel in data.chunks(channels) {
            for channel in 0..3 {
                let value = pixel[channel % channels];
                assert!(value.abs_diff(color[channel]) <= 25, "{ink:?} {pixel:?}");
            }
        }
    }
}

pub(super) fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut text = Vec::new();
    for group in data.chunks(4) {
        let mut bytes = [0; 4];
        bytes[..group.len()].copy_from_slice(group);
        let value = u32::from_be_bytes(bytes);
        if value == 0 && group.len() == 4 {
            text.push(b'z');
            continue;
        }
        let digits = [4, 3, 2, 1, 0].map(|power| (value / 85_u32.pow(power) % 85) as u8 + b'!');
        text.extend_from_slice(&digits[..=group.len()]);
        text.push(b'\n');
    }
    text.extend_from_slice(b"~>");
    text
}

/// Muchos programas ponen la página escaneada dentro de un formulario.
#[test]
fn an_image_inside_forms_keeps_its_resolution() {
    let mut pdf = Pdf::new();
    let identity = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let data = noise(80 * 120);
    let scan = pdf.add(image(80, 120, "DeviceGray", 8, data.clone()));
    // Entre los dos formularios y la página: escala 2 y un desplazamiento que
    // se anula.
    let inner = form(
        &mut pdf,
        "I",
        scan,
        [2.0, 0.0, 0.0, 2.0, 3.0, 4.0],
        "q 10 0 0 15 0 0 cm /I Do Q",
    );
    let outer = form(
        &mut pdf,
        "N",
        inner,
        [1.0, 0.0, 0.0, 1.0, -3.0, 0.0],
        "q 1 0 0 1 0 -4 cm /N Do Q",
    );
    let page = |object| {
        Page::new(20.0, 30.0, "/N Do").with_resource("XObject", dictionary! { "N" => object })
    };
    pdf.push(page(outer));
    pdf.push(page(outer).with("Rotate", 180));
    pdf.push(page(outer).after("1 1 5 5 re f"));
    let drawn = form(&mut pdf, "N", inner, identity, "/N Do 1 1 5 5 re f");
    pdf.push(page(drawn));
    // Hasta 16 formularios se comprueban las imágenes. Con más, no se importa.
    let mut nested = form(&mut pdf, "I", scan, identity, &covering(20.0, 30.0));
    for _ in 1..16 {
        nested = form(&mut pdf, "N", nested, identity, "/N Do");
    }
    pdf.push(page(nested));
    let nested = form(&mut pdf, "N", nested, identity, "/N Do");
    pdf.push(page(nested));

    let source = open(pdf);
    let rotated: Vec<u8> = data.iter().rev().copied().collect();
    for (index, expected) in [(0, &data), (1, &rotated), (4, &data)] {
        let page = source.load(index).unwrap();
        assert_eq!(page.pdf.unwrap().extraction, NATIVE, "{index}");
        assert_eq!(
            pixels(&page),
            (80, 120, PixelFormat::Gray8, expected.as_slice())
        );
    }
    assert_eq!(source.info(2).extraction, RENDERED);
    assert_eq!(source.info(3).extraction, RENDERED);
    assert_eq!(source.load(5), Err(DAMAGED));
}

/// PDFium separa un nivel los canales de algunos grises al aplicar un perfil.
#[test]
fn neutral_images_with_a_profile_are_gray() {
    let mut pdf = Pdf::new();
    let mut gamma = b"curv\0\0\0\0\0\0\0\x01".to_vec();
    gamma.extend_from_slice(&[2, 51]);
    let profile = rgb_profile(SRGB_COLORANTS, &gamma);
    let profile = pdf.add(Stream::new(dictionary! { "N" => 3 }, profile));
    let neutral: Vec<u8> = (0..=255).flat_map(|level| [level; 3]).collect();
    // Después de aplicar el perfil sigue a dos niveles del gris.
    let tinted = [128, 128, 130].repeat(256);
    let nearly = [128, 128, 129].repeat(256);
    for (data, has_profile) in [(neutral, true), (tinted, true), (nearly, false)] {
        let space: Object = if has_profile {
            vec!["ICCBased".into(), profile.into()].into()
        } else {
            "DeviceRGB".into()
        };
        let image = pdf.add(image(16, 16, space, 8, data));
        let page = || Page::new(16.0, 16.0, covering(16.0, 16.0)).with_image(image);
        pdf.push(page());
        pdf.push(page().after(OUTSIDE));
    }
    // Lo mismo con `Lab`, y con `CalRGB` si PDFium lo convierte por llevar `Decode`. Su
    // blanco no es exactamente el de la matriz.
    let calibration = dictionary! {
        "WhitePoint" => numbers(&[0.9505, 1.0, 1.092]),
        "Gamma" => numbers(&[2.2; 3]),
        "Matrix" => numbers(&[
            0.4124, 0.2126, 0.0193, 0.3576, 0.7152, 0.1192, 0.1805, 0.0722, 0.9505,
        ]),
    };
    let light = (0..=255).flat_map(|level| [level / 2; 3]).collect();
    let space = vec!["CalRGB".into(), calibration.into()];
    let mut calibrated = image(16, 16, space, 8, light);
    calibrated
        .dict
        .set("Decode", numbers(&[1.0, 0.0, 1.0, 0.0, 1.0, 0.0]));
    pdf.push(Page::covered(16.0, 16.0, calibrated));
    let white = dictionary! { "WhitePoint" => numbers(&[0.9505, 1.0, 1.089]) };
    let space = vec!["Lab".into(), white.into()];
    let lab = image(16, 16, space, 8, [100, 128, 128].repeat(256));
    pdf.push(Page::covered(16.0, 16.0, lab));
    let source = open_at(pdf, 72);
    let page = |index| source.load(index).unwrap();
    for index in [0, 1, 6, 7] {
        assert_eq!(pixels(&page(index)).2, PixelFormat::Gray8, "{index}");
    }
    // Un color real se conserva, y sin perfil basta con un nivel.
    for (index, difference) in [(2, 2), (3, 2), (4, 1), (5, 1)] {
        let page = page(index);
        let (_, _, format, data) = pixels(&page);
        assert_eq!(format, PixelFormat::Rgb8, "{index}");
        assert_eq!(data[2] - data[0], difference, "{index}");
    }
}
