use musubi_domain::stages::ingest::UnsupportedVariant;

use super::*;

/// Valores planos por bloque, que un JPEG guarda sin pérdida.
fn level(plane: usize, x: usize, y: usize) -> u8 {
    (17 + 61 * plane + 23 * x + 41 * y) as u8
}

fn expected(width: usize, height: usize, planes: usize) -> Vec<u8> {
    (0..width * height)
        .flat_map(|index| {
            let (x, y) = (index % width / 8, index / width / 8);
            (0..planes).map(move |plane| level(plane, x, y))
        })
        .collect()
}

#[test]
fn sequential_and_progressive_images_decode_to_known_pixels() {
    for (planes, format, passes) in [
        (1, PixelFormat::Gray8, GRAY_PASSES),
        (3, PixelFormat::Rgb8, COLOR_PASSES),
    ] {
        let mut jpeg = Jpeg::flat(35, 21, planes, level);
        let known = (35, 21, format, expected(35, 21, planes));
        for restart_interval in [0, 1, 3] {
            jpeg.restart_interval = restart_interval;
            assert_eq!(pixels(&jpeg.sequential()), known);
            assert_eq!(pixels(&jpeg.separate()), known);
            assert_eq!(pixels(&jpeg.progressive(passes)), known);
        }
    }
}

/// Los mismos coeficientes, escritos en una pasada o en diez con
/// refinamientos, dan la misma imagen. Comprueba que el recorrido acepta
/// todas las formas válidas, incluidos los submuestreos habituales.
#[test]
fn progressive_images_match_the_sequential_ones() {
    let mut random = Random(77);
    for (sampling, passes) in [
        (&[(1, 1)][..], GRAY_PASSES),
        (&[(2, 2)], GRAY_PASSES),
        (&[(1, 1); 3], COLOR_PASSES),
        (&[(2, 1), (1, 1), (1, 1)], COLOR_PASSES),
        (&[(2, 2), (1, 1), (1, 1)], COLOR_PASSES),
        (&[(1, 2), (1, 1), (1, 1)], COLOR_PASSES),
    ] {
        for (width, height) in [(1, 1), (16, 16), (45, 27)] {
            let mut jpeg = Jpeg::noisy(width, height, sampling, &mut random);
            let reference = pixels(&jpeg.sequential());
            for restart_interval in [0, 2] {
                jpeg.restart_interval = restart_interval;
                assert_eq!(pixels(&jpeg.sequential()), reference, "{sampling:?}");
                assert_eq!(pixels(&jpeg.separate()), reference, "{sampling:?}");
                assert_eq!(
                    pixels(&jpeg.progressive(passes)),
                    reference,
                    "{sampling:?} {width}x{height}"
                );
            }
        }
    }
}

/// Tablas estándar, con códigos de más de 8 bits.
#[test]
fn standard_huffman_tables_are_supported() {
    let mut random = Random(19);
    let gray = random.bytes(64 * 48);
    let (width, height, format, data) = pixels(&jpeg_standard(64, 48, &gray));
    assert_eq!((width, height, format), (64, 48, PixelFormat::Gray8));
    // Ruido a calidad 95: el error es pequeño, pero no nulo.
    assert_near(&data, &gray, 24);
    let color = random.bytes(64 * 48 * 3);
    assert_eq!(pixels(&jpeg_standard(64, 48, &color)).2, PixelFormat::Rgb8);
}

#[test]
fn bytes_after_the_end_are_ignored() {
    let jpeg = Jpeg::flat(8, 8, 1, |_, _, _| 90).sequential();
    let mut extended = jpeg.clone();
    extended.extend_from_slice(&jpeg);
    extended.extend_from_slice(b"\xFF\xD8\xFF resto");
    assert_eq!(pixels(&extended), pixels(&jpeg));
}

/// Sin los identificadores `R`, `G` y `B`, el marcador Adobe con
/// transformación 0 es lo único que indica que la imagen no está en YCbCr.
#[test]
fn the_adobe_marker_selects_rgb() {
    let mut jpeg = Jpeg::flat(16, 8, 3, level).sequential();
    let frame = position(&jpeg, &[0xFF, 0xC0]) + 10;
    let scan = position(&jpeg, &[0xFF, 0xDA]) + 5;
    for component in 0..3 {
        jpeg[frame + 3 * component] = component as u8 + 1;
        jpeg[scan + 2 * component] = component as u8 + 1;
    }
    let adobe = jpeg_segment(0xEE, b"Adobe\0\x64\0\0\0\0\0");
    assert_eq!(
        pixels(&with_segments(&jpeg, &[adobe])),
        (16, 8, PixelFormat::Rgb8, expected(16, 8, 3))
    );
    assert_ne!(pixels(&jpeg).3, expected(16, 8, 3));
}

/// Una imagen de cuatro componentes completa y válida: el rechazo no se debe a
/// que esté dañada.
#[test]
fn cmyk_images_are_unsupported_with_or_without_adobe_marker() {
    let cmyk = Jpeg::flat(16, 8, 4, level).sequential();
    let unsupported = Err(PageFailure::Unsupported(UnsupportedVariant::Cmyk));
    assert_eq!(load(&cmyk), unsupported);
    // Transformación 2: YCCK.
    let adobe = jpeg_segment(0xEE, b"Adobe\0\x64\0\0\0\0\x02");
    assert_eq!(load(&with_segments(&cmyk, &[adobe])), unsupported);
}

/// Procesos y precisiones de T.81 que ninguna dependencia decodifica: el
/// archivo no está dañado. Basta la cabecera, porque no se lee nada más.
#[test]
fn valid_processes_without_a_decoder_are_unsupported() {
    let unsupported = PageFailure::Unsupported(UnsupportedVariant::Format);
    for planes in [1, 3] {
        let jpeg = Jpeg::flat(8, 8, planes, level).sequential();
        let frame = position(&jpeg, &[0xFF, 0xC0]);
        for (marker, precision, expected) in [
            // Secuencial y progresivo de 12 bits.
            (0xC1, 12, unsupported),
            (0xC2, 12, unsupported),
            // Sin pérdida, de 2 a 16 bits.
            (0xC3, 2, unsupported),
            (0xC3, 8, unsupported),
            (0xC3, 16, unsupported),
            // Diferenciales y su cabecera jerárquica.
            (0xC5, 8, unsupported),
            (0xC6, 8, unsupported),
            (0xC7, 16, unsupported),
            (0xDE, 8, unsupported),
            // Aritméticos.
            (0xC9, 8, unsupported),
            (0xCA, 12, unsupported),
            (0xCB, 16, unsupported),
            (0xCD, 8, unsupported),
            (0xCE, 8, unsupported),
            (0xCF, 8, unsupported),
            // Precisiones que el proceso no permite.
            (0xC0, 12, DAMAGED),
            (0xC1, 9, DAMAGED),
            (0xC2, 16, DAMAGED),
            (0xC3, 1, DAMAGED),
            (0xC3, 17, DAMAGED),
            (0xC9, 10, DAMAGED),
        ] {
            let mut altered = jpeg.clone();
            altered[frame + 1] = marker;
            altered[frame + 4] = precision;
            assert_eq!(load(&altered), Err(expected), "{marker:X} {precision}");
        }

        // Aritmético con la cabecera incoherente: altura o anchura nula,
        // submuestreo nulo y más componentes de las que hay.
        for (at, value) in [(6, 0), (8, 0), (11, 0x01), (9, 2)] {
            let mut altered = jpeg.clone();
            altered[frame + 1] = 0xC9;
            altered[frame + at] = value;
            assert_eq!(load(&altered), Err(DAMAGED), "{at}");
        }
    }
}

/// Un JPEG en YCbCr sin croma da canales idénticos.
#[test]
fn colorless_jpegs_are_stored_as_gray() {
    let mut jpeg = Jpeg::flat(
        24,
        16,
        3,
        |plane, x, y| {
            if plane == 0 { level(0, x, y) } else { 128 }
        },
    )
    .sequential();
    let frame = position(&jpeg, &[0xFF, 0xC0]) + 10;
    let scan = position(&jpeg, &[0xFF, 0xDA]) + 5;
    for component in 0..3 {
        jpeg[frame + 3 * component] = component as u8 + 1;
        jpeg[scan + 2 * component] = component as u8 + 1;
    }
    assert_eq!(
        pixels(&jpeg),
        (24, 16, PixelFormat::Gray8, expected(24, 16, 1))
    );
}

/// Los datos comprimidos se cortan y el archivo se vuelve a cerrar con `EOI`:
/// el contenedor es correcto y un decodificador tolerante rellenaría el resto.
#[test]
fn cut_scan_data_is_damage_even_if_the_file_is_closed() {
    let mut random = Random(8);
    let noise = random.bytes(40 * 40);
    let jpeg = Jpeg::noisy(40, 40, &[(1, 1)], &mut random);
    for (name, bytes) in [
        ("estándar", jpeg_standard(40, 40, &noise)),
        ("secuencial", jpeg.sequential()),
        ("progresivo", jpeg.progressive(GRAY_PASSES)),
    ] {
        let start = position(&bytes, &[0xFF, 0xDA]) + 10;
        let end = bytes.len() - 2;
        for cut in (start..end - 2).step_by(3) {
            let closed = [&bytes[..cut], &[0xFF, 0xD9]].concat();
            assert_eq!(load(&closed), Err(DAMAGED), "{name}: {cut} de {end}");
        }
        for cut in [start + 10, (start + end) / 2] {
            // Faltan 20 bytes en medio.
            let cut = [&bytes[..cut], &bytes[cut + 20..]].concat();
            assert_eq!(load(&cut), Err(DAMAGED), "{name}");
        }
    }
}

/// Cada archivo contiene pasadas completas, pero no todas.
#[test]
fn progressive_images_need_every_scan() {
    let mut random = Random(21);
    let gray = Jpeg::noisy(24, 24, &[(1, 1)], &mut random);
    let color = Jpeg::noisy(24, 24, &[(1, 1); 3], &mut random);
    for (jpeg, passes) in [(&gray, GRAY_PASSES), (&color, COLOR_PASSES)] {
        assert!(load(&jpeg.progressive(passes)).is_ok());
        for count in 0..passes.len() {
            assert_eq!(
                load(&jpeg.progressive(&passes[..count])),
                Err(DAMAGED),
                "{count}"
            );
        }
        // Una pasada repetida o fuera de orden tampoco es válida.
        let repeated = [passes, &passes[passes.len() - 1..]].concat();
        assert_eq!(load(&jpeg.progressive(&repeated)), Err(DAMAGED));
    }
}

#[test]
fn restart_markers_must_be_in_sequence() {
    let mut jpeg = Jpeg::flat(80, 8, 1, level);
    jpeg.restart_interval = 1;
    let bytes = jpeg.sequential();
    assert!(load(&bytes).is_ok());
    let mut altered = bytes.clone();
    altered[position(&bytes, &[0xFF, 0xD3]) + 1] = 0xD4;
    assert_eq!(load(&altered), Err(DAMAGED));
}

#[test]
fn oversized_dimensions_are_rejected_before_decoding() {
    let mut color = Jpeg::flat(8, 8, 3, level);
    (color.width, color.height) = (65_535, 65_535);
    let header = |jpeg: &Jpeg| {
        let mut small = Jpeg::flat(8, 8, jpeg.planes.len(), level).sequential();
        let at = position(&small, &[0xFF, 0xC0]) + 5;
        small[at..at + 2].copy_from_slice(&(jpeg.height as u16).to_be_bytes());
        small[at + 2..at + 4].copy_from_slice(&(jpeg.width as u16).to_be_bytes());
        small
    };
    assert_eq!(load(&header(&color)), Err(PageFailure::TooLarge));
    // La altura 0 anuncia un segmento DNL, que no se admite.
    color.height = 0;
    assert_eq!(load(&header(&color)), Err(DAMAGED));

    let exact = Jpeg::flat(16, 8, 3, level).sequential();
    for (image, expected) in [
        (16 * 8 * 3, None),
        (16 * 8 * 3 - 1, Some(PageFailure::TooLarge)),
    ] {
        assert_eq!(
            load_with(&exact, &Limits { image, ..LIMITS }).err(),
            expected
        );
    }
}

/// Lo que retiene el decodificador depende de las pasadas: nada si la imagen
/// llega de una vez, 2 bytes por coeficiente en progresivo y 4 por separado.
#[test]
fn images_in_several_scans_have_a_coefficient_limit() {
    let jpeg = Jpeg::flat(16, 8, 3, level);
    let coefficients = 16 * 8 * 3;
    for (bytes, retained) in [
        (jpeg.progressive(COLOR_PASSES), 2 * coefficients),
        (jpeg.separate(), 4 * coefficients),
    ] {
        for (limit, expected) in [
            (retained, None),
            (retained - 1, Some(PageFailure::TooLarge)),
        ] {
            let limits = Limits {
                coefficients: limit,
                ..LIMITS
            };
            assert_eq!(load_with(&bytes, &limits).err(), expected);
        }
    }
    let limits = Limits {
        coefficients: 0,
        ..LIMITS
    };
    assert!(load_with(&jpeg.sequential(), &limits).is_ok());
}

/// Un DC de `size` bits ocupa `16 + size` bits con sus dos símbolos: cada
/// tamaño termina en otra posición del último byte.
#[test]
fn filler_bytes_are_accepted_at_every_bit_alignment() {
    for size in 0..8 {
        let mut jpeg = Jpeg::flat(16, 8, 1, |_, _, _| 128);
        jpeg.planes[0].blocks[0][0] = if size == 0 { 0 } else { 1 << (size - 1) };
        jpeg.planes[0].blocks[1][0] = 2 * jpeg.planes[0].blocks[0][0];
        jpeg.restart_interval = 1;
        for bytes in [jpeg.sequential(), {
            jpeg.restart_interval = 0;
            jpeg.sequential()
        }] {
            let reference = pixels(&bytes);
            let restart = bytes.windows(2).position(|pair| pair == [0xFF, 0xD0]);
            for at in restart.into_iter().chain([bytes.len() - 2]) {
                for filler in [&[0][..], &[0xFF, 0], &[0, 0, 0], &[0xFF, 0, 0]] {
                    let filled = [&bytes[..at], filler, &bytes[at..]].concat();
                    assert_eq!(pixels(&filled), reference, "{size} {at} {filler:?}");
                }
                // Un byte con otro contenido son datos que nadie ha leído.
                let extra = [&bytes[..at], &[0x5A], &bytes[at..]].concat();
                assert_eq!(load(&extra), Err(DAMAGED), "{size} {at}");
            }
        }
    }
}

#[test]
fn images_with_the_height_in_a_later_segment_are_unsupported() {
    let mut jpeg = Jpeg::flat(16, 8, 1, level).sequential();
    let frame = position(&jpeg, &[0xFF, 0xC0]);
    jpeg[frame + 5..frame + 7].fill(0);
    assert_eq!(load(&jpeg), Err(DAMAGED));

    let line_count = jpeg_segment(0xDC, &[0, 8]);
    let end = jpeg.len() - 2;
    let complete = [&jpeg[..end], &line_count, &jpeg[end..]].concat();
    assert_eq!(
        load(&complete),
        Err(PageFailure::Unsupported(UnsupportedVariant::Format))
    );
    // Antes de la primera pasada no vale, ni dentro de otro segmento.
    for segment in [line_count.clone(), jpeg_segment(0xFE, &line_count)] {
        assert_eq!(load(&with_segments(&jpeg, &[segment])), Err(DAMAGED));
    }
    // Cortado antes de llegar a `DNL`.
    assert_eq!(load(&jpeg[..end]), Err(DAMAGED));
}

/// Un coeficiente por pasada, y los primeros en dos.
#[test]
fn the_number_of_scans_is_limited() {
    let jpeg = Jpeg::noisy(8, 8, &[(1, 1)], &mut Random(31));
    let passes = |count: usize| -> Vec<Pass> {
        let refined = count - 64;
        let first = (0..64).map(|at| (&[0][..], at, at, 0, u8::from(at < refined)));
        let second = (0..refined).map(|at| (&[0][..], at, at, 1, 0));
        first.chain(second).collect()
    };
    assert_eq!(passes(100).len(), 100);
    assert_eq!(
        pixels(&jpeg.progressive(&passes(100))),
        pixels(&jpeg.sequential())
    );
    assert_eq!(load(&jpeg.progressive(&passes(101))), Err(DAMAGED));
}

/// Una serie de bloques vacíos no puede pasar del final ni de un reinicio.
#[test]
fn end_of_band_runs_must_end_with_their_segment() {
    const PASSES: &[Pass] = &[(&[0], 0, 0, 0, 0), (&[0], 1, 63, 0, 0)];
    for (width, restart_interval) in [(8, 0), (16, 1)] {
        let mut jpeg = Jpeg::flat(width, 8, 1, |_, _, _| 128);
        jpeg.restart_interval = restart_interval;
        let bytes = jpeg.progressive(PASSES);
        assert!(load(&bytes).is_ok());
        // La segunda pasada empieza con una serie de un bloque: ocho bits a 0.
        let scan = position(&bytes, &[0xFF, 0xDA, 0, 8, 1, b'R', 0, 1, 63, 0]) + 10;
        assert_eq!(bytes[scan], 0);
        // Serie de dos bloques: símbolo 0x10, un bit a 0 y relleno.
        let longer = [&bytes[..scan], &[0x10, 0x7F], &bytes[scan + 1..]].concat();
        assert_eq!(load(&longer), Err(DAMAGED), "{width}");
    }
}

#[test]
fn interleaved_scans_have_at_most_ten_blocks_per_unit() {
    let mut random = Random(41);
    let valid = Jpeg::noisy(32, 32, &[(2, 2), (2, 2), (1, 1)], &mut random);
    assert!(load(&valid.sequential()).is_ok());
    let excessive = Jpeg::noisy(32, 32, &[(2, 2), (2, 2), (2, 2)], &mut random);
    assert_eq!(load(&excessive.sequential()), Err(DAMAGED));
}

#[test]
fn a_second_frame_header_is_damage() {
    let bytes = Jpeg::flat(8, 8, 1, level).sequential();
    let frame = position(&bytes, &[0xFF, 0xC0]);
    let end = frame + 2 + usize::from(bytes[frame + 3]);
    let repeated = [&bytes[..end], &bytes[frame..end], &bytes[end..]].concat();
    assert_eq!(load(&repeated), Err(DAMAGED));

    // También si después se repiten todas las pasadas, que por sí solas son
    // correctas.
    for bytes in [
        bytes,
        Jpeg::flat(8, 8, 1, level).progressive(&[(&[0], 0, 0, 0, 0), (&[0], 1, 63, 0, 0)]),
    ] {
        let frame = bytes
            .windows(2)
            .position(|pair| matches!(pair, [0xFF, 0xC0 | 0xC2]))
            .unwrap();
        let end = bytes.len() - 2;
        let repeated = [&bytes[..end], &bytes[frame..]].concat();
        assert_eq!(load(&repeated), Err(DAMAGED));
    }
}
