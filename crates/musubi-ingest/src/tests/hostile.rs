//! Archivos cortados, alterados y con longitudes falsas.
//!
//! Lo que se comprueba siempre es que `load` devuelve un resultado: un pánico
//! haría fallar la prueba. La memoria se mide en `tests/memory.rs`.

use musubi_domain::stages::ingest::UnsupportedVariant;

use super::*;

/// Un archivo pequeño de cada variante, con EXIF. Sin perfil, porque preparar
/// la conversión cuesta mucho más que decodificar estas imágenes: tienen su
/// propia prueba.
fn samples() -> Vec<(&'static str, Vec<u8>)> {
    let mut random = Random(99);
    let exif = tiff(true, Some(6), Some(([(300, 1), (300, 1)], Some(2))));
    let exif_app1 = jpeg_segment(0xE1, &[b"Exif\0\0", exif.as_slice()].concat());
    let with_metadata = |jpeg: &[u8]| with_segments(jpeg, &[jfif(1, 300, 300), exif_app1.clone()]);

    let color = random.bytes(20 * 20 * 3);
    let png = |interlaced, depth: u8, random: &mut Random| {
        let data = random.bytes(20 * 20 * 4 * usize::from(depth) / 8);
        let mut png = Png::new(20, 20, RGBA, depth, data).with(b"eXIf", &exif);
        png.interlaced = interlaced;
        png.bytes()
    };
    let subsampled = Jpeg::noisy(20, 20, &[(2, 2), (1, 1), (1, 1)], &mut random);
    let mut restarted = Jpeg::noisy(20, 20, &[(2, 1), (1, 2), (1, 1)], &mut random);
    restarted.restart_interval = 1;
    let mut alpha = vec![0b0100];
    alpha.extend(random.bytes(400));
    vec![
        ("PNG", png(false, 8, &mut random)),
        ("PNG entrelazado", png(true, 16, &mut random)),
        ("JPEG", with_metadata(&jpeg_standard(20, 20, &color))),
        ("JPEG 4:2:0", with_metadata(&subsampled.sequential())),
        ("JPEG separado", subsampled.separate()),
        ("JPEG reinicios", restarted.sequential()),
        ("JPEG progresivo", subsampled.progressive(COLOR_PASSES)),
        (
            "WEBP sin pérdida",
            riff(&[
                (b"VP8X", &vp8x(0b1000, 20, 20)),
                (b"VP8L", &vp8l(20, 20, &color)),
                (b"EXIF", &exif),
            ]),
        ),
        (
            "WEBP con pérdida",
            riff(&[
                (b"VP8X", &vp8x(0b1_0000, 20, 20)),
                (b"ALPH", &alpha),
                (b"VP8 ", &vp8(20, 20, [64, 64])),
            ]),
        ),
    ]
}

#[test]
fn the_samples_are_valid() {
    for (name, bytes) in samples() {
        assert!(load(&bytes).is_ok(), "{name}: {:?}", load(&bytes));
    }
}

/// Ningún corte produce una página: siempre falta el final.
#[test]
fn every_truncation_is_damage() {
    for (name, bytes) in samples() {
        for length in (0..bytes.len()).step_by(1 + bytes.len() / 400) {
            assert_eq!(load(&bytes[..length]), Err(DAMAGED), "{name}: {length}");
        }
        assert_eq!(load(&bytes[..bytes.len() - 1]), Err(DAMAGED), "{name}");
    }
}

#[test]
fn altered_files_never_panic() {
    let mut random = Random(0x5EED);
    for (_, bytes) in samples() {
        for _ in 0..400 {
            let mut altered = bytes.clone();
            for _ in 0..1 + random.below(4) {
                let at = random.below(altered.len());
                altered[at] = random.next() as u8;
            }
            let _ = load(&altered);
        }
    }
}

/// En PNG los CRC esconden casi todas las alteraciones: se recalculan para que
/// lleguen al contenido de cada bloque.
#[test]
fn altered_png_chunks_with_valid_checksums_never_panic() {
    let mut random = Random(0xC4C);
    for (_, bytes) in samples().into_iter().take(2) {
        for _ in 0..600 {
            let mut altered = bytes.clone();
            let mut starts = Vec::new();
            let mut at = 8;
            while at < altered.len() {
                let length = u32::from_be_bytes(altered[at..at + 4].try_into().unwrap()) as usize;
                starts.push((at, length));
                at += length + 12;
            }
            let (start, length) = starts[random.below(starts.len())];
            if length == 0 {
                continue;
            }
            altered[start + 8 + random.below(length)] = random.next() as u8;
            let crc = crc32(&altered[start + 4..start + 8 + length]);
            altered[start + 8 + length..][..4].copy_from_slice(&crc.to_be_bytes());
            let _ = load(&altered);
        }
    }
}

#[test]
fn altered_profiles_never_panic() {
    let mut random = Random(0x1CC);
    let mut table = b"mAB \0\0\0\0\x03\x03\0\0".to_vec();
    table.extend(random.bytes(300));
    let profiles = [
        rotated_profile(),
        rgb_profile(
            SRGB_COLORANTS,
            b"curv\0\0\0\0\0\0\0\x03\0\0\x40\0\xFF\xFF\0\0",
        ),
        icc(b"RGB ", &[(b"A2B0", table)]),
    ];
    for profile in profiles {
        for _ in 0..150 {
            let mut altered = profile.clone();
            for _ in 0..1 + random.below(3) {
                let at = 128 + random.below(altered.len() - 128);
                altered[at] = random.next() as u8;
            }
            let file = riff(&[
                (b"VP8X", &vp8x(0b10_0000, 2, 1)),
                (b"ICCP", &altered),
                (b"VP8L", &vp8l(2, 1, &[1, 2, 3, 4, 5, 6])),
            ]);
            // La imagen está entera: el perfil nunca impide cargarla.
            assert!(load(&file).is_ok());
        }
    }
}

/// Cada campo de longitud, con valores que no corresponden.
#[test]
fn false_lengths_are_damage() {
    let png = Png::new(2, 2, GRAY, 8, vec![0; 4])
        .with(b"tEXt", b"a\0b")
        .bytes();
    for at in [8, position(&png, b"tEXt") - 4, position(&png, b"IDAT") - 4] {
        for length in [0, 1, 0x7FFF_FFFF, u32::MAX] {
            let mut altered = png.clone();
            altered[at..at + 4].copy_from_slice(&length.to_be_bytes());
            assert_eq!(load(&altered), Err(DAMAGED), "PNG {at} {length}");
        }
    }
    let jpeg = Jpeg::flat(16, 16, 3, |_, _, _| 5).sequential();
    for marker in [0xDB, 0xC0, 0xC4, 0xDA] {
        let at = position(&jpeg, &[0xFF, marker]) + 2;
        for length in [0, 1, 2, 3, u16::MAX] {
            let mut altered = jpeg.clone();
            altered[at..at + 2].copy_from_slice(&length.to_be_bytes());
            assert_eq!(load(&altered), Err(DAMAGED), "JPEG {marker:X} {length}");
        }
    }
    let webp = webp_lossless(2, 2, &[7; 12]);
    for at in [4, 16] {
        for length in [0, 1, 0x7FFF_FFFF, u32::MAX] {
            let mut altered = webp.clone();
            altered[at..at + 4].copy_from_slice(&length.to_le_bytes());
            assert_eq!(load(&altered), Err(DAMAGED), "WEBP {at} {length}");
        }
    }
}

#[test]
fn other_content_is_classified_by_its_signature() {
    let format = PageFailure::Unsupported(UnsupportedVariant::Format);
    for content in [
        b"GIF89a".as_slice(),
        b"BM\0\0\0\0",
        b"II*\0\x08\0\0\0",
        b"MM\0*\0\0\0\x08",
        b"MM\0+\0\x08\0\0",
        b"\0\0\0\x1Cftypavif\0\0\0\0",
        b"\0\0\0\x18ftypheic\0\0\0\0",
        b"\0\0\0\x18ftypmif1\0\0\0\0",
        b"\0\0\0\x0CJXL \r\n\x87\n",
        b"\xFF\x0A\0\0",
        b"\0\0\0\x0CjP  \r\n\x87\n",
        b"\xFF\x4F\xFF\x51\0\x29",
        b"8BPS\0\x01",
    ] {
        assert_eq!(load(content), Err(format), "{content:?}");
    }
    for content in [
        b"".as_slice(),
        b"\x89PNG",
        b"\xFF\xD8",
        b"RIFF\x04\0\0\0WAVE",
        b"\0\0\0\x18ftypisom\0\0\0\0",
        b"%PDF-1.7",
        b"\x89PNG\r\n\x1a\n",
        b"\xFF\xD8\xFF",
        b"RIFF\x04\0\0\0WEBP",
    ] {
        assert_eq!(load(content), Err(DAMAGED), "{content:?}");
    }
}
