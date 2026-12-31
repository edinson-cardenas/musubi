use musubi_domain::PixelSize;
use musubi_domain::stages::ingest::{NormalizedImage, UnsupportedVariant};

use super::*;
use crate::encode_png;

#[test]
fn every_color_type_and_depth_is_normalized() {
    let palette: &[u8] = &[10, 20, 30, 40, 50, 60, 70, 80, 90, 1, 2, 3];
    let cases: [(&str, Png, PixelFormat, Vec<u8>); 9] = [
        (
            "gris de 1 bit",
            Png::new(3, 1, GRAY, 1, vec![0b1010_0000]),
            PixelFormat::Gray8,
            vec![255, 0, 255],
        ),
        (
            "gris de 2 bits",
            Png::new(4, 1, GRAY, 2, vec![0b0001_1011]),
            PixelFormat::Gray8,
            vec![0, 85, 170, 255],
        ),
        (
            "gris de 4 bits",
            Png::new(2, 1, GRAY, 4, vec![0x1E]),
            PixelFormat::Gray8,
            vec![17, 238],
        ),
        (
            "gris de 16 bits",
            // 0x7FFF / 257 = 127,498 y 0x8080 / 257 = 128. Truncar daría 127,
            // 128 y, para 0x01FF, 1 en vez de 2.
            Png::new(3, 1, GRAY, 16, vec![0x7F, 0xFF, 0x80, 0x80, 0x01, 0xFF]),
            PixelFormat::Gray8,
            vec![127, 128, 2],
        ),
        (
            "RGB de 8 bits",
            Png::new(2, 1, RGB, 8, vec![1, 2, 3, 4, 5, 6]),
            PixelFormat::Rgb8,
            vec![1, 2, 3, 4, 5, 6],
        ),
        (
            "RGB de 16 bits",
            Png::new(1, 1, RGB, 16, vec![0x01, 0xFF, 0x00, 0x00, 0xFF, 0xFF]),
            PixelFormat::Rgb8,
            vec![2, 0, 255],
        ),
        (
            "paleta de 2 bits",
            Png::new(4, 1, INDEXED, 2, vec![0b1101_0010]).with(b"PLTE", palette),
            PixelFormat::Rgb8,
            vec![1, 2, 3, 40, 50, 60, 10, 20, 30, 70, 80, 90],
        ),
        (
            "RGBA de 8 bits",
            // 100·51/255 + 255·204/255 = 20 + 204.
            Png::new(2, 1, RGBA, 8, vec![100, 0, 255, 51, 9, 8, 7, 255]),
            PixelFormat::Rgb8,
            vec![224, 204, 255, 9, 8, 7],
        ),
        (
            "RGBA de 16 bits",
            Png::new(1, 1, RGBA, 16, vec![0, 0, 0xFF, 0xFF, 0, 0, 0x80, 0x00]),
            PixelFormat::Rgb8,
            // Medio punto de transparencia sobre negro: 32 767 / 257 = 127,5.
            vec![127, 255, 127],
        ),
    ];
    for (name, png, format, expected) in cases {
        let (width, height) = (png.width, png.height);
        assert_eq!(
            pixels(&png.bytes()),
            (width, height, format, expected),
            "{name}"
        );
    }
}

/// El gris con transparencia sigue siendo gris y no pierde la transparencia.
#[test]
fn gray_with_alpha_is_composed_over_white() {
    let png = Png::new(3, 1, GRAY_ALPHA, 8, vec![0, 0, 0, 255, 100, 51]);
    assert_eq!(
        pixels(&png.bytes()),
        (3, 1, PixelFormat::Gray8, vec![255, 0, 224])
    );
    let png = Png::new(1, 1, GRAY_ALPHA, 16, vec![0, 0, 0x33, 0x33]);
    assert_eq!(pixels(&png.bytes()).3, [204]);
}

#[test]
fn trns_makes_its_color_transparent() {
    let gray = Png::new(2, 1, GRAY, 8, vec![40, 41]).with(b"tRNS", &[0, 40]);
    assert_eq!(pixels(&gray.bytes()).3, [255, 41]);
    let deep = Png::new(2, 1, GRAY, 16, vec![0x28, 0x28, 0x28, 0x29]).with(b"tRNS", &[0x28, 0x28]);
    assert_eq!(pixels(&deep.bytes()).3, [255, 40]);
    let color = Png::new(2, 1, RGB, 8, vec![1, 2, 3, 1, 2, 4]).with(b"tRNS", &[0, 1, 0, 2, 0, 3]);
    assert_eq!(pixels(&color.bytes()).3, [255, 255, 255, 1, 2, 4]);
    let palette = Png::new(2, 1, INDEXED, 8, vec![0, 1])
        .with(b"PLTE", &[0, 0, 0, 100, 0, 255])
        .with(b"tRNS", &[0, 51]);
    assert_eq!(pixels(&palette.bytes()).3, [255, 255, 255, 224, 204, 255]);
}

/// Se decide con los píxeles ya compuestos: el color de uno transparente no
/// cuenta, y el de uno semitransparente sí.
#[test]
fn colorless_pages_are_stored_as_gray() {
    let gray = [7, 7, 7, 0, 0, 0, 255, 255, 255];
    let known = (3, 1, PixelFormat::Gray8, vec![7, 0, 255]);
    let mut png = Png::new(3, 1, RGB, 8, gray.to_vec());
    assert_eq!(pixels(&png.bytes()), known);
    png.interlaced = true;
    assert_eq!(pixels(&png.bytes()), known);
    let deep = gray.iter().flat_map(|&sample| [sample; 2]).collect();
    assert_eq!(pixels(&Png::new(3, 1, RGB, 16, deep).bytes()), known);
    let palette = Png::new(3, 1, INDEXED, 8, vec![0, 1, 2]).with(b"PLTE", &gray);
    assert_eq!(pixels(&palette.bytes()), known);

    let hidden = [200, 10, 90, 0, 100, 100, 100, 51];
    assert_eq!(
        pixels(&Png::new(2, 1, RGBA, 8, hidden.to_vec()).bytes()),
        (2, 1, PixelFormat::Gray8, vec![255, 224])
    );
    let visible = [200, 10, 90, 128, 100, 100, 100, 51];
    assert_eq!(
        pixels(&Png::new(2, 1, RGBA, 8, visible.to_vec()).bytes()),
        (2, 1, PixelFormat::Rgb8, vec![227, 132, 172, 224, 224, 224])
    );
}

/// Un solo nivel de diferencia, en un solo canal, conserva los tres.
#[test]
fn a_single_colored_pixel_keeps_the_page_in_rgb() {
    let count = 31 * 17;
    for pixel in [0, count / 2, count - 1] {
        for channel in 0..3 {
            let mut data = vec![120; 3 * count];
            data[3 * pixel + channel] = 121;
            let known = (31, 17, PixelFormat::Rgb8, data.clone());
            assert_eq!(pixels(&webp_lossless(31, 17, &data)), known);
            assert_eq!(pixels(&Png::new(31, 17, RGB, 8, data).bytes()), known);
        }
    }
}

/// Fórmula entera de la composición a 8 bits, para todas las parejas.
#[test]
fn alpha_composition_is_exact_for_every_value() {
    let samples: Vec<u8> = (0..=255_u8)
        .flat_map(|value| (0..=255_u8).flat_map(move |alpha| [value, alpha]))
        .collect();
    let expected: Vec<u8> = samples
        .chunks(2)
        .map(|pair| {
            let (value, alpha) = (u32::from(pair[0]), u32::from(pair[1]));
            ((value * alpha + 255 * (255 - alpha) + 127) / 255) as u8
        })
        .collect();
    let png = Png::new(256, 256, GRAY_ALPHA, 8, samples);
    assert_eq!(pixels(&png.bytes()).3, expected);
}

/// Con 16 bits, el resultado es la mezcla exacta redondeada una sola vez.
#[test]
fn sixteen_bit_composition_is_rounded_once() {
    let mut random = Random(16);
    let data = random.bytes(128 * 128 * 4);
    let expected: Vec<u8> = data
        .chunks(4)
        .map(|pixel| {
            let [value, alpha] =
                [0, 2].map(|at| u64::from(u16::from_be_bytes([pixel[at], pixel[at + 1]])));
            let mixed = value * alpha + 65_535 * (65_535 - alpha);
            let level = 65_535 * 257;
            ((2 * mixed + level) / (2 * level)) as u8
        })
        .collect();
    let png = Png::new(128, 128, GRAY_ALPHA, 16, data);
    assert_eq!(pixels(&png.bytes()).3, expected);
}

#[test]
fn interlaced_images_match_the_plain_ones() {
    let mut random = Random(11);
    for (color, depth, samples) in [
        (GRAY, 8, 1),
        (RGB, 8, 3),
        (RGBA, 8, 4),
        (GRAY_ALPHA, 16, 4),
        (RGB, 16, 6),
    ] {
        for (width, height) in [(1, 1), (3, 5), (8, 8), (13, 9)] {
            let data = random.bytes((width * height) as usize * samples);
            let mut png = Png::new(width, height, color, depth, data);
            let plain = pixels(&png.bytes());
            png.interlaced = true;
            assert_eq!(pixels(&png.bytes()), plain, "{color} {width}x{height}");
        }
    }
}

#[test]
fn animated_pngs_are_unsupported() {
    let control = [0, 0, 0, 2, 0, 0, 0, 0];
    let animated = Png::new(1, 1, GRAY, 8, vec![0]).with(b"acTL", &control);
    assert_eq!(
        load(&animated.bytes()),
        Err(PageFailure::Unsupported(UnsupportedVariant::Animated))
    );
    // La palabra en otro bloque no convierte la imagen en animada.
    let text = Png::new(1, 1, GRAY, 8, vec![7]).with(b"tEXt", b"Comment\0acTL ANIM");
    assert_eq!(pixels(&text.bytes()).3, [7]);
}

#[test]
fn missing_rows_checksums_and_end_are_damage() {
    let mut random = Random(5);
    let png = Png::new(20, 30, GRAY, 8, random.bytes(600));
    let bytes = png.bytes();
    let data = position(&bytes, b"IDAT") + 4;

    // Los datos comprimidos y los CRC son correctos: solo se detecta al leer
    // todas las filas.
    let mut short = Png::new(20, 31, GRAY, 8, png.pixels.clone());
    assert_eq!(load(&short.bytes()), Err(DAMAGED));
    short.interlaced = false;
    short.height = 60;
    assert_eq!(load(&short.bytes()), Err(DAMAGED));

    for at in [data + 100, bytes.len() - 1, data - 9] {
        let mut altered = bytes.clone();
        altered[at] ^= 0xFF;
        assert_eq!(load(&altered), Err(DAMAGED), "{at}");
    }
    assert_eq!(load(&bytes[..bytes.len() - 12]), Err(DAMAGED));
}

/// Los bloques que cambian la página no se pueden ignorar si están dañados. El
/// contenido sigue siendo legible: solo el CRC delata el cambio.
#[test]
fn corrupt_orientation_and_resolution_chunks_are_damage() {
    let exif = tiff(false, Some(6), None);
    let phys = [0, 0, 0x2E, 0x23, 0, 0, 0x2E, 0x23, 1];
    let image = || Png::new(2, 1, GRAY, 8, vec![1, 2]);
    let mut after = image();
    after.after.push(png_chunk(b"eXIf", &exif));
    for (name, png, kind) in [
        ("eXIf", image().with(b"eXIf", &exif), b"eXIf"),
        ("eXIf después de la imagen", after, b"eXIf"),
        ("pHYs", image().with(b"pHYs", &phys), b"pHYs"),
    ] {
        let bytes = png.bytes();
        assert!(load(&bytes).is_ok(), "{name}");
        let at = position(&bytes, kind);
        let length = u32::from_be_bytes(bytes[at - 4..at].try_into().unwrap()) as usize;
        // Primer byte de datos, último y CRC.
        for altered_at in [at + 4, at + 3 + length, at + 4 + length] {
            let mut altered = bytes.clone();
            altered[altered_at] ^= 1;
            assert_eq!(load(&altered), Err(DAMAGED), "{name}: {altered_at}");
        }
    }

    // Los que no cambian la página se siguen ignorando, igual que lo que haya
    // detrás de `IEND`.
    let mut bytes = image().with(b"tEXt", b"a\0b").bytes();
    let at = position(&bytes, b"tEXt");
    bytes[at + 6] ^= 1;
    let mut trailing = png_chunk(b"eXIf", &exif);
    trailing[8] ^= 1;
    bytes.extend(trailing);
    assert_eq!(pixels(&bytes).3, [1, 2]);
}

#[test]
fn palettes_and_dimensions_must_be_valid() {
    assert_eq!(
        load(&Png::new(1, 1, INDEXED, 8, vec![0]).bytes()),
        Err(DAMAGED)
    );
    let mut bytes = Png::new(1, 1, GRAY, 8, vec![0]).bytes();
    let header = [0, 0, 0, 0, 0, 0, 0, 1, 8, GRAY, 0, 0, 0];
    bytes[8..33].copy_from_slice(&png_chunk(b"IHDR", &header));
    assert_eq!(load(&bytes), Err(DAMAGED));
}

/// La imagen real es de un píxel: si se llegara a decodificar, el error sería
/// de daño.
#[test]
fn oversized_dimensions_are_rejected_before_decoding() {
    for (width, height, color, depth) in [
        (12_000, 12_000, GRAY, 8),
        (6_000, 8_000, RGB, 8),
        // Cabe en RGB, pero no con la transparencia que hay que decodificar.
        (6_000, 6_000, RGBA, 8),
        (1, 0x7FFF_FFFF, GRAY, 8),
        (0x7FFF_FFFF, 1, GRAY, 8),
        (0x7FFF_FFFF, 0x7FFF_FFFF, RGBA, 16),
    ] {
        let png = Png::new(1, 1, color, depth, vec![0; 8]);
        let mut bytes = png.bytes();
        let mut header = [u32::to_be_bytes(width), u32::to_be_bytes(height)].concat();
        header.extend_from_slice(&[depth, color, 0, 0, 0]);
        bytes[8..33].copy_from_slice(&png_chunk(b"IHDR", &header));
        assert_eq!(load(&bytes), Err(PageFailure::TooLarge), "{width}x{height}");
    }
}

/// Una tira que las etapas de visión no podrían procesar se rechaza al importarla.
#[test]
fn a_strip_can_be_as_long_as_the_side_limit() {
    let limit = 65_536;
    for (side, expected) in [(limit, None), (limit + 1, Some(PageFailure::TooLarge))] {
        let rows = |width: usize, height: usize| vec![255; width * height];
        let wide = Png::new(side, 1, GRAY, 8, rows(side as usize, 1)).bytes();
        let tall = Png::new(1, side, GRAY, 8, rows(1, side as usize)).bytes();
        assert_eq!(load(&wide).err(), expected, "{side} de ancho");
        assert_eq!(load(&tall).err(), expected, "{side} de alto");
    }
}

/// Los 16 bits se miden como 8, que es como queda la imagen.
#[test]
fn the_image_limit_is_inclusive_and_counts_eight_bits() {
    for (depth, bytes) in [(8, 2 * 3 * 3), (16, 2 * 3 * 3 * 2)] {
        let png = Png::new(3, 2, RGB, depth, vec![0; bytes]).bytes();
        for (image, expected) in [(18, None), (17, Some(PageFailure::TooLarge))] {
            let limits = Limits { image, ..LIMITS };
            assert_eq!(load_with(&png, &limits).err(), expected);
        }
    }
}

#[test]
fn encoded_images_round_trip_without_metadata() {
    let mut random = Random(3);
    let size = PixelSize::new(37, 41).unwrap();
    let count = 37 * 41;
    for (image, format) in [
        (
            NormalizedImage::gray8(size, random.bytes(count)).unwrap(),
            PixelFormat::Gray8,
        ),
        (
            NormalizedImage::rgb8(size, random.bytes(3 * count)).unwrap(),
            PixelFormat::Rgb8,
        ),
    ] {
        let encoded = encode_png(&image).unwrap();
        assert_eq!(encode_png(&image).unwrap(), encoded);
        assert_eq!(
            pixels(&encoded),
            (37, 41, format, image.as_image().view().data().to_vec())
        );

        // Solo los bloques imprescindibles.
        let mut rest = &encoded[8..];
        let mut kinds = Vec::new();
        while !rest.is_empty() {
            let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            kinds.push(rest[4..8].to_vec());
            rest = &rest[length + 12..];
        }
        kinds.dedup();
        assert_eq!(kinds, [b"IHDR", b"IDAT", b"IEND"]);
    }
}
