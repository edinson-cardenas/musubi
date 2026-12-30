use musubi_domain::stages::ingest::IngestedPage;

use super::*;

const PHYS_300_DPI: u32 = 11_811;

fn phys(x: u32, y: u32, unit: u8) -> Vec<u8> {
    let mut data = [x.to_be_bytes(), y.to_be_bytes()].concat();
    data.push(unit);
    data
}

fn png() -> Png {
    Png::new(60, 30, GRAY, 8, vec![0; 1_800])
}

fn exif_segment(block: &[u8]) -> Vec<u8> {
    jpeg_segment(0xE1, &[b"Exif\0\0", block].concat())
}

fn webp_with_exif(width: u32, height: u32, data: &[u8], block: &[u8]) -> Vec<u8> {
    riff(&[
        (b"VP8X", &vp8x(0b1000, width, height)),
        (b"VP8L", &vp8l(width, height, data)),
        (b"EXIF", block),
    ])
}

/// La imagen guardada es, por filas, `1 2 3 / 4 5 6`. Los resultados son los
/// de la tabla de orientaciones de EXIF 2.32.
const ORIENTED: [(u16, u32, u32, [u8; 6]); 8] = [
    (1, 3, 2, [1, 2, 3, 4, 5, 6]),
    (2, 3, 2, [3, 2, 1, 6, 5, 4]),
    (3, 3, 2, [6, 5, 4, 3, 2, 1]),
    (4, 3, 2, [4, 5, 6, 1, 2, 3]),
    (5, 2, 3, [1, 4, 2, 5, 3, 6]),
    (6, 2, 3, [4, 1, 5, 2, 6, 3]),
    (7, 2, 3, [6, 3, 5, 2, 4, 1]),
    (8, 2, 3, [3, 6, 2, 5, 1, 4]),
];

/// Orientación y DPI distintos por eje: 200 a lo ancho y 100 a lo alto de la
/// imagen guardada. Al girar 90° cada resolución sigue a su eje.
#[test]
fn the_eight_orientations_apply_to_every_format_and_carry_the_resolution() {
    for (orientation, width, height, expected) in ORIENTED {
        let expected_dpi = if orientation < 5 {
            [200.0, 100.0]
        } else {
            [100.0, 200.0]
        };
        for big_endian in [false, true] {
            let block = tiff(
                big_endian,
                Some(orientation),
                Some(([(200, 1), (1_000, 10)], Some(2))),
            );
            let stored = vec![1, 2, 3, 4, 5, 6];
            let before = Png::new(3, 2, GRAY, 8, stored.clone()).with(b"eXIf", &block);
            let mut after = Png::new(3, 2, GRAY, 8, stored.clone());
            after.after.push(png_chunk(b"eXIf", &block));
            for png in [before, after] {
                let bytes = png.bytes();
                assert_eq!(
                    pixels(&bytes),
                    (width, height, PixelFormat::Gray8, expected.to_vec()),
                    "PNG {orientation}"
                );
                assert_eq!(dpi(&bytes), (expected_dpi, ResolutionOrigin::Declared));
            }

            let color: Vec<u8> = stored.iter().flat_map(|&v| [v, v + 10, v + 20]).collect();
            let webp = webp_with_exif(3, 2, &color, &block);
            let expected_color: Vec<u8> =
                expected.iter().flat_map(|&v| [v, v + 10, v + 20]).collect();
            assert_eq!(
                pixels(&webp),
                (width, height, PixelFormat::Rgb8, expected_color),
                "WEBP {orientation}"
            );
            assert_eq!(dpi(&webp), (expected_dpi, ResolutionOrigin::Declared));

            // Un bloque de 8×8 por valor.
            let jpeg = Jpeg::flat(24, 16, 1, |_, x, y| stored[3 * y + x] * 30).sequential();
            let jpeg = with_segments(&jpeg, &[exif_segment(&block)]);
            let (jpeg_width, jpeg_height, _, data) = pixels(&jpeg);
            assert_eq!((jpeg_width, jpeg_height), (8 * width, 8 * height));
            for (index, value) in expected.iter().enumerate() {
                let (x, y) = (index % width as usize, index / width as usize);
                let at = (8 * y + 3) * 8 * width as usize + 8 * x + 3;
                assert_eq!(data[at], value * 30, "JPEG {orientation}");
            }
            assert_eq!(dpi(&jpeg), (expected_dpi, ResolutionOrigin::Declared));
        }
    }
}

/// `pHYs` también se refiere a la imagen guardada.
#[test]
fn the_physical_size_of_a_rotated_png_follows_its_axes() {
    let bytes = png()
        .with(b"pHYs", &phys(PHYS_300_DPI, PHYS_300_DPI / 2, 1))
        .with(b"eXIf", &tiff(false, Some(6), None))
        .bytes();
    let page = load(&bytes).unwrap();
    let size = page.image.as_image().size();
    assert_eq!((size.width(), size.height()), (30, 60));
    // 60 px a 300 DPI son 14,4 pt; 30 px a 150 DPI, también.
    assert!((page.physical.width_pt() - 14.401).abs() < 0.002);
    assert!((page.physical.height_pt() - 14.4).abs() < 0.001);
}

/// 20 DPI son 787,4 px/m y 10 000 DPI son 393 700,8 px/m: cada pareja son los
/// dos enteros contiguos al límite. El otro eje es siempre válido.
#[test]
fn the_usable_interval_applies_to_each_axis() {
    for (inside, outside) in [(788, 787), (393_700, 393_701)] {
        for (x, y) in [(inside, PHYS_300_DPI), (PHYS_300_DPI, inside)] {
            let bytes = png().with(b"pHYs", &phys(x, y, 1)).bytes();
            let expected = [x, y].map(|value| (f64::from(value) * 0.0254 * 100.0).round() / 100.0);
            let (actual, origin) = dpi(&bytes);
            assert_eq!(origin, ResolutionOrigin::Declared);
            for (actual, expected) in actual.into_iter().zip(expected) {
                assert!((actual - expected).abs() <= 0.02, "{actual} {expected}");
            }
        }
        for (x, y) in [(outside, PHYS_300_DPI), (PHYS_300_DPI, outside)] {
            let bytes = png().with(b"pHYs", &phys(x, y, 1)).bytes();
            assert_eq!(dpi(&bytes), ([300.0; 2], ResolutionOrigin::Assumed));
        }
    }
}

#[test]
fn unusable_resolutions_are_assumed_with_the_requested_dpi() {
    let jpeg = Jpeg::flat(60, 30, 1, |_, _, _| 0).sequential();
    let jpeg_with = |segment| with_segments(&jpeg, &[segment]);
    let png_with = |x, y, unit| png().with(b"pHYs", &phys(x, y, unit)).bytes();
    let rational = |axes, unit| exif_segment(&tiff(false, None, Some((axes, unit))));
    for bytes in [
        png().bytes(),
        png_with(PHYS_300_DPI, PHYS_300_DPI, 0),
        png_with(PHYS_300_DPI, PHYS_300_DPI, 7),
        png_with(0, 0, 1),
        png_with(u32::MAX, PHYS_300_DPI, 1),
        jpeg.clone(),
        jpeg_with(jfif(0, 300, 300)),
        jpeg_with(jfif(1, 300, 0)),
        jpeg_with(jfif(1, 19, 300)),
        jpeg_with(jfif(2, 3, 3_938)),
        jpeg_with(rational([(300, 0), (300, 1)], Some(2))),
        jpeg_with(rational([(0, 0), (0, 0)], Some(2))),
        jpeg_with(rational([(300, 1), (1, 300)], Some(2))),
        // Unidad 1: sin medida absoluta.
        jpeg_with(rational([(300, 1), (300, 1)], Some(1))),
        webp_lossless(60, 30, &[0; 5_400]),
    ] {
        let page = page::normalize(bytes, options_dpi(150), &LIMITS).unwrap();
        assert_eq!(page.resolution, ResolutionOrigin::Assumed);
        // 60×30 px a 150 DPI.
        assert_eq!(page.physical.width_pt(), 28.8);
        assert_eq!(page.physical.height_pt(), 14.4);
    }
}

#[test]
fn jfif_and_exif_resolutions_use_their_unit_and_priority() {
    let jpeg = Jpeg::flat(60, 30, 1, |_, _, _| 0).sequential();
    let exif = |unit| exif_segment(&tiff(true, None, Some(([(250, 1), (125, 1)], unit))));
    for (segments, expected) in [
        (vec![jfif(1, 200, 100)], [200.0, 100.0]),
        // 100 y 50 píxeles por centímetro.
        (vec![jfif(2, 100, 50)], [254.0, 127.0]),
        (vec![exif(Some(2))], [250.0, 125.0]),
        (vec![exif(Some(3))], [635.0, 317.5]),
        // Sin unidad, EXIF usa la pulgada.
        (vec![exif(None)], [250.0, 125.0]),
        (vec![jfif(1, 200, 100), exif(Some(2))], [200.0, 100.0]),
        (vec![exif(Some(2)), jfif(1, 200, 100)], [200.0, 100.0]),
        // JFIF sin unidad o inutilizable deja paso a EXIF.
        (vec![jfif(0, 1, 1), exif(Some(2))], [250.0, 125.0]),
        (vec![jfif(1, 1, 1), exif(Some(2))], [250.0, 125.0]),
    ] {
        let bytes = with_segments(&jpeg, &segments);
        assert_eq!(dpi(&bytes), (expected, ResolutionOrigin::Declared));
    }
    // `pHYs` tiene prioridad sobre EXIF. 100 DPI son 3 937 píxeles por metro.
    let both = png().with(b"pHYs", &phys(3_937, 7_874, 1)).with(
        b"eXIf",
        &tiff(true, None, Some(([(250, 1), (125, 1)], None))),
    );
    assert_eq!(
        dpi(&both.bytes()),
        ([100.0, 200.0], ResolutionOrigin::Declared)
    );
    let png = png().with(b"pHYs", &phys(1, 1, 0)).with(
        b"eXIf",
        &tiff(true, None, Some(([(250, 1), (125, 1)], None))),
    );
    assert_eq!(
        dpi(&png.bytes()),
        ([250.0, 125.0], ResolutionOrigin::Declared)
    );
}

/// 72 DPI en los dos ejes es el valor por defecto de muchos programas.
#[test]
fn a_default_72_dpi_is_not_a_declared_resolution() {
    let jpeg = Jpeg::flat(60, 30, 1, |_, _, _| 0).sequential();
    let exif = |x, y| tiff(false, None, Some(([(x, 1), (y, 1)], Some(2))));
    let exif_cm = |side| tiff(false, None, Some(([(side, 1); 2], Some(3))));
    let webp = |x, y| webp_with_exif(60, 30, &[0; 5_400], &exif(x, y));
    let png_phys = |x, y| png().with(b"pHYs", &phys(x, y, 1));
    let png_exif = |x, y| png().with(b"eXIf", &exif(x, y)).bytes();
    let jpeg_with = |segments: &[Vec<u8>]| with_segments(&jpeg, segments);

    // 72 DPI son 2 834,6 px/m: se redondea a los dos lados.
    for bytes in [
        png_phys(2_834, 2_834).bytes(),
        png_phys(2_835, 2_835).bytes(),
        png_phys(2_834, 2_835).bytes(),
        jpeg_with(&[jfif(1, 72, 72)]),
        jpeg_with(&[exif_segment(&exif(72, 72))]),
        // 28 píxeles por centímetro son 71,12 DPI.
        jpeg_with(&[jfif(2, 28, 28)]),
        jpeg_with(&[exif_segment(&exif_cm(28))]),
        // 72,5 DPI: el margen también vale por arriba.
        jpeg_with(&[exif_segment(&tiff(
            false,
            None,
            Some(([(725, 10); 2], Some(2))),
        ))]),
        png_exif(72, 72),
        webp(72, 72),
        // Ninguna de las dos fuentes sirve.
        png_phys(2_835, 2_835).with(b"eXIf", &exif(72, 72)).bytes(),
    ] {
        let page = page::normalize(bytes, options_dpi(150), &LIMITS).unwrap();
        assert_eq!(page.resolution, ResolutionOrigin::Assumed);
        // 60×30 px a 150 DPI.
        assert_eq!(page.physical.width_pt(), 28.8);
        assert_eq!(page.physical.height_pt(), 14.4);
    }

    let declared = |bytes: &[u8], expected: [f64; 2]| {
        assert_eq!(dpi(bytes), (expected, ResolutionOrigin::Declared));
    };
    // Deja paso a la siguiente fuente.
    let both = png_phys(2_835, 2_835).with(b"eXIf", &exif(300, 300));
    declared(&both.bytes(), [300.0; 2]);
    let both = [jfif(1, 72, 72), exif_segment(&exif(300, 300))];
    declared(&jpeg_with(&both), [300.0; 2]);
    // Con un solo eje en 72, o con otro valor, alguien lo ha elegido.
    for (x, y) in [(72, 300), (300, 72), (71, 71), (73, 73), (96, 96)] {
        let expected = [f64::from(x), f64::from(y)];
        declared(&jpeg_with(&[jfif(1, x, y)]), expected);
        declared(&png_exif(x.into(), y.into()), expected);
        declared(&webp(x.into(), y.into()), expected);
    }
    // Los enteros por centímetro contiguos a 28.
    for (side, expected) in [(27, 68.58), (29, 73.66)] {
        declared(&jpeg_with(&[jfif(2, side, side)]), [expected; 2]);
        let segment = exif_segment(&exif_cm(side.into()));
        declared(&jpeg_with(&[segment]), [expected; 2]);
    }
    // 71 DPI son 2 795,3 px/m y 73 son 2 874,02: no llegan justos.
    for (side, expected) in [(2_795, 70.99), (2_796, 71.02), (2_874, 73.0)] {
        declared(&png_phys(side, side).bytes(), [expected; 2]);
    }
    // 71,98 y 299,99 DPI.
    declared(&png_phys(2_834, PHYS_300_DPI).bytes(), [71.98, 300.0]);
}

/// El tamaño asumido también se gira con la imagen.
#[test]
fn the_assumed_size_of_a_rotated_page_follows_its_axes() {
    let block = tiff(false, Some(6), Some(([(72, 1); 2], Some(2))));
    let bytes = png().with(b"eXIf", &block).bytes();
    let page = page::normalize(bytes, options_dpi(150), &LIMITS).unwrap();
    assert_eq!(page.resolution, ResolutionOrigin::Assumed);
    let size = page.image.as_image().size();
    assert_eq!((size.width(), size.height()), (30, 60));
    assert_eq!(page.physical.width_pt(), 14.4);
    assert_eq!(page.physical.height_pt(), 28.8);
}

/// Un EXIF mal formado se ignora: la imagen está entera.
#[test]
fn malformed_exif_never_rejects_nor_rotates_the_page() {
    let block = tiff(false, Some(6), Some(([(200, 1), (200, 1)], Some(2))));
    let load_with_exif = |block: &[u8]| -> IngestedPage {
        load(
            &Png::new(3, 2, GRAY, 8, vec![1, 2, 3, 4, 5, 6])
                .with(b"eXIf", block)
                .bytes(),
        )
        .unwrap()
    };
    let is_rotated = |page: &IngestedPage| page.image.as_image().size().width() == 2;
    assert!(is_rotated(&load_with_exif(&block)));
    // Algunos programas repiten el prefijo de JPEG en otros formatos.
    assert!(is_rotated(&load_with_exif(
        &[b"Exif\0\0", &block[..]].concat()
    )));

    let altered = |at: usize, bytes: &[u8]| {
        let mut block = block.clone();
        block[at..at + bytes.len()].copy_from_slice(bytes);
        block
    };
    for (name, block) in [
        ("vacío", vec![]),
        ("sin firma", altered(0, b"XX")),
        ("directorio fuera", altered(4, &u32::MAX.to_le_bytes())),
        ("tipo incorrecto", altered(12, &[4, 0])),
        ("varios valores", altered(14, &[2, 0, 0, 0])),
        ("orientación 0", altered(18, &[0, 0])),
        ("orientación 9", altered(18, &[9, 0])),
        ("orientación 262", altered(18, &[6, 1])),
    ] {
        let page = load_with_exif(&block);
        assert!(!is_rotated(&page), "{name}");
    }
    // Más entradas de las que caben: se leen las que hay.
    assert!(is_rotated(&load_with_exif(&altered(8, &[0xFF, 0xFF]))));
    // Un racional fuera del bloque deja la resolución sin declarar.
    let page = load_with_exif(&altered(30, &u32::MAX.to_le_bytes()));
    assert_eq!(page.resolution, ResolutionOrigin::Assumed);
    for length in 0..block.len() {
        load_with_exif(&block[..length]);
    }
}

/// Una orientación que no se lee daría una página girada sin aviso.
#[test]
fn exif_blocks_over_the_limit_reject_the_page() {
    let block = tiff(false, Some(1), None);
    let limits = |exif| Limits { exif, ..LIMITS };
    let png = Png::new(1, 1, GRAY, 8, vec![0])
        .with(b"eXIf", &block)
        .bytes();
    let webp = webp_with_exif(1, 1, &[0; 3], &block);
    for bytes in [png, webp] {
        assert!(load_with(&bytes, &limits(block.len())).is_ok());
        assert_eq!(
            load_with(&bytes, &limits(block.len() - 1)).err(),
            Some(PageFailure::TooLarge)
        );
    }
}

/// `png` ignora otros errores de los bloques auxiliares, pero no el de agotar
/// su presupuesto: la orientación no se pierde sin aviso.
#[test]
fn exif_blocks_over_the_decoder_budget_are_never_dropped() {
    let mut block = tiff(false, Some(6), None);
    block.resize(5 * 1024 * 1024, 0);
    let mut png = Png::new(1, 1, GRAY, 8, vec![0]);
    png.after.push(png_chunk(b"eXIf", &block));
    assert_eq!(load(&png.bytes()), Err(PageFailure::TooLarge));
}
