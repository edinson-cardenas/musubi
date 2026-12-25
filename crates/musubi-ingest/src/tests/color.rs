use musubi_domain::stages::ingest::ProfileOutcome;

use super::*;

/// La misma imagen de tres píxeles en los tres formatos, con un perfil.
fn with_profile(data: &[u8; 9], profile: &[u8]) -> [Vec<u8>; 3] {
    let png = Png::new(3, 1, RGB, 8, data.to_vec()).with_profile(profile);
    // Un bloque de 8×8 por píxel.
    let jpeg = Jpeg::flat(24, 8, 3, |plane, x, _| data[3 * x + plane]).sequential();
    let webp = riff(&[
        (b"VP8X", &vp8x(0b10_0000, 3, 1)),
        (b"ICCP", profile),
        (b"VP8L", &vp8l(3, 1, data)),
    ]);
    [
        png.bytes(),
        with_segments(&jpeg, &icc_segments(profile, 2)),
        webp,
    ]
}

/// Un píxel de cada bloque de la imagen anterior.
fn three_pixels(bytes: &[u8]) -> ([u8; 9], ProfileOutcome) {
    let page = load(bytes).unwrap();
    let image = page.image.as_image();
    let step = image.size().width() as usize / 3;
    let data = image.view().data();
    let pixels = std::array::from_fn(|index| data[index / 3 * step * 3 + index % 3]);
    (pixels, page.profile)
}

/// Perfil con los canales permutados: el resultado son los mismos valores en
/// otro orden, con independencia de la curva.
#[test]
fn a_profile_with_rotated_channels_rotates_the_pixels_in_every_format() {
    let data = [200, 100, 50, 0, 255, 128, 10, 20, 240];
    for bytes in with_profile(&data, &rotated_profile()) {
        let (actual, outcome) = three_pixels(&bytes);
        assert_eq!(outcome, ProfileOutcome::Converted);
        assert_near(&actual, &[50, 200, 100, 128, 0, 255, 240, 10, 20], 1);
    }
}

/// Con una curva identidad, cada valor se codifica con la fórmula de sRGB.
#[test]
fn a_linear_profile_applies_the_srgb_curve() {
    let profile = rgb_profile(SRGB_COLORANTS, &linear_curve());
    let expected = |value: u8| (srgb_encode(f64::from(value) / 255.0) * 255.0).round() as u8;
    // La fórmula, comprobada con valores publicados: 0,5 lineal es 188.
    assert_eq!(expected(128), 188);
    for value in [0, 1, 5, 40, 128, 200, 255] {
        // Con color, para que la página siga en RGB.
        let data = [value, 0, 255, 255, value, 0, 0, 255, value];
        for bytes in with_profile(&data, &profile) {
            let (actual, outcome) = three_pixels(&bytes);
            assert_eq!(outcome, ProfileOutcome::Converted);
            assert_near(&actual, &data.map(expected), 1);
        }
    }
}

#[test]
fn an_srgb_profile_keeps_every_value() {
    let profile = rgb_profile(SRGB_COLORANTS, &srgb_curve());
    let data: Vec<u8> = (0..=255)
        .flat_map(|value| [value, 255 - value, 128])
        .collect();
    let png = Png::new(256, 1, RGB, 8, data.clone()).with_profile(&profile);
    let page = load(&png.bytes()).unwrap();
    assert_eq!(page.profile, ProfileOutcome::Converted);
    assert_near(page.image.as_image().view().data(), &data, 1);
}

/// Una página gris guardada en RGB con perfil sRGB sigue siendo neutra después
/// de convertirla.
#[test]
fn neutral_pages_with_an_srgb_profile_become_gray() {
    let profile = rgb_profile(SRGB_COLORANTS, &srgb_curve());
    let data = (0..=255).flat_map(|value| [value; 3]).collect();
    let png = Png::new(256, 1, RGB, 8, data).with_profile(&profile);
    let (_, _, format, data) = pixels(&png.bytes());
    assert_eq!(format, PixelFormat::Gray8);
    assert_near(&data, &(0..=255).collect::<Vec<u8>>(), 1);
}

const ADOBE_RGB: [[f64; 3]; 3] = [
    [0.609_74, 0.311_11, 0.019_47],
    [0.205_28, 0.625_67, 0.060_87],
    [0.149_19, 0.063_22, 0.744_57],
];
/// Gamma 2,2 en octavos de byte: 563 / 256.
const GAMMA: u16 = 563;

fn gamma_curve(gamma: u16) -> Vec<u8> {
    let mut curve = b"curv\0\0\0\0\0\0\0\x01".to_vec();
    curve.extend(gamma.to_be_bytes());
    curve.extend([0; 2]);
    curve
}

/// Valor sRGB de un gris de 8 bits con esa gamma, según las fórmulas.
fn gamma_to_srgb(value: u8, gamma: u16) -> f64 {
    srgb_encode((f64::from(value) / 255.0).powf(f64::from(gamma) / 256.0)) * 255.0
}

/// Perfil con los colorantes de sRGB y una gamma por canal: el valor de cada
/// canal solo depende de la suya, y si no coinciden tiñe los grises.
fn tinting_profile(gammas: [u16; 3]) -> Vec<u8> {
    let mut tags = Vec::new();
    for (signature, colorant) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().zip(SRGB_COLORANTS) {
        tags.push((signature, xyz(colorant)));
    }
    for (signature, gamma) in [b"rTRC", b"gTRC", b"bTRC"].into_iter().zip(gammas) {
        tags.push((signature, gamma_curve(gamma)));
    }
    icc(b"RGB ", &tags)
}

fn all_grays() -> Vec<u8> {
    (0..=255).flat_map(|value| [value; 3]).collect()
}

/// Mayor separación entre canales de un mismo píxel, en los índices indicados.
fn separation(data: &[u8], channels: [usize; 2]) -> u8 {
    let [left, right] = channels;
    data.chunks(3)
        .map(|pixel| pixel[left].abs_diff(pixel[right]))
        .max()
        .unwrap()
}

/// El redondeo del perfil separa los canales de algunos grises, pero la página
/// no tenía color. Un solo píxel de origen con un nivel de color lo cambia, y
/// entonces los grises vecinos muestran esa separación.
#[test]
fn neutral_pages_stay_gray_after_a_profile_that_rounds_them() {
    let expected: Vec<u8> = (0..=255)
        .map(|value| gamma_to_srgb(value, GAMMA).round() as u8)
        .collect();
    for colorants in [ADOBE_RGB, SRGB_COLORANTS] {
        let profile = rgb_profile(colorants, &gamma_curve(GAMMA));
        let files = |data: &[u8]| {
            let mut interlaced = Png::new(256, 1, RGB, 8, data.to_vec()).with_profile(&profile);
            interlaced.interlaced = true;
            let deep = data.iter().flat_map(|&sample| [sample; 2]).collect();
            [
                Png::new(256, 1, RGB, 8, data.to_vec())
                    .with_profile(&profile)
                    .bytes(),
                interlaced.bytes(),
                Png::new(256, 1, RGB, 16, deep)
                    .with_profile(&profile)
                    .bytes(),
                riff(&[
                    (b"VP8X", &vp8x(0b10_0000, 256, 1)),
                    (b"ICCP", &profile),
                    (b"VP8L", &vp8l(256, 1, data)),
                ]),
            ]
        };
        let grays = files(&all_grays()).map(|bytes| {
            assert_eq!(load(&bytes).unwrap().profile, ProfileOutcome::Converted);
            let (_, _, format, data) = pixels(&bytes);
            assert_eq!(format, PixelFormat::Gray8);
            assert_near(&data, &expected, 1);
            data
        });
        for (pixel, channel) in [(0, 0), (128, 1), (255, 2)] {
            let mut data = all_grays();
            data[3 * pixel + channel] ^= 1;
            for (bytes, mut gray) in files(&data).into_iter().zip(grays.clone()) {
                let (_, _, format, mut data) = pixels(&bytes);
                assert_eq!(format, PixelFormat::Rgb8, "{pixel} {channel}");
                data.drain(3 * pixel..3 * pixel + 3);
                let widest = [[0, 1], [1, 2], [0, 2]].map(|pair| separation(&data, pair));
                assert_eq!(widest.into_iter().max(), Some(1));
                // La página gris guarda el verde, que no siempre coincide
                // con los otros dos.
                gray.remove(pixel);
                let channel = |at| data.iter().copied().skip(at).step_by(3);
                assert!(channel(1).eq(gray.iter().copied()));
                assert!(!channel(0).eq(channel(1)));
            }
        }
    }
}

/// Un bloque de 8×8 por cada gris.
#[test]
fn neutral_jpegs_stay_gray_after_a_profile_that_rounds_them() {
    let profile = rgb_profile(ADOBE_RGB, &gamma_curve(GAMMA));
    let convert = |red_of_100: u8| {
        let jpeg = Jpeg::flat(2_048, 8, 3, |plane, x, _| {
            if (plane, x) == (0, 100) {
                red_of_100
            } else {
                x as u8
            }
        });
        let bytes = with_segments(&jpeg.sequential(), &icc_segments(&profile, 1));
        let (_, _, format, data) = pixels(&bytes);
        (format, data)
    };
    let (format, data) = convert(100);
    assert_eq!(format, PixelFormat::Gray8);
    let row: Vec<u8> = data[..2_048].iter().step_by(8).copied().collect();
    let expected: Vec<u8> = (0..=255)
        .map(|value| gamma_to_srgb(value, GAMMA).round() as u8)
        .collect();
    assert_near(&row, &expected, 1);
    assert_eq!(convert(101).0, PixelFormat::Rgb8);
}

/// Cada canal usa su curva, también cuando dos coinciden y la otra no.
#[test]
fn every_channel_uses_its_own_curve() {
    let (low, high) = (461, GAMMA);
    for gammas in [
        [low, high, high],
        [high, low, high],
        [high, high, low],
        [low, high, 640],
    ] {
        let data: Vec<u8> = (0..=255)
            .flat_map(|value| [value, 255 - value, value ^ 0x55])
            .collect();
        let expected: Vec<u8> = data
            .chunks(3)
            .flat_map(|pixel| {
                [0, 1, 2].map(|at| gamma_to_srgb(pixel[at], gammas[at]).round() as u8)
            })
            .collect();
        let png = Png::new(256, 1, RGB, 8, data).with_profile(&tinting_profile(gammas));
        assert_near(&pixels(&png.bytes()).3, &expected, 1);
    }
}

/// En 16 bits, un color menor que un nivel de 8 también es color.
#[test]
fn the_source_color_is_checked_with_its_full_depth() {
    let mut data: Vec<u8> = all_grays().iter().flat_map(|&sample| [sample; 2]).collect();
    data[6 * 100 + 1] ^= 1;
    let png =
        Png::new(256, 1, RGB, 16, data).with_profile(&rgb_profile(ADOBE_RGB, &gamma_curve(GAMMA)));
    assert_eq!(pixels(&png.bytes()).2, PixelFormat::Rgb8);
}

/// Un perfil que tiñe los grises deja la página en color, tanto si se nota
/// como si la separación es de solo dos niveles.
#[test]
fn profiles_that_tint_grays_keep_the_page_in_rgb() {
    let convert = |gammas| {
        let png = Png::new(256, 1, RGB, 8, all_grays()).with_profile(&tinting_profile(gammas));
        let (_, _, format, data) = pixels(&png.bytes());
        assert_eq!(format, PixelFormat::Rgb8, "{gammas:?}");
        let expected: Vec<u8> = (0..=255)
            .flat_map(|value| gammas.map(|gamma| gamma_to_srgb(value, gamma).round() as u8))
            .collect();
        assert_near(&data, &expected, 1);
        data
    };
    // Gamma 1,8 en el rojo.
    assert!(separation(&convert([461, GAMMA, GAMMA]), [0, 1]) > 15);
    assert_eq!(separation(&convert([GAMMA, GAMMA, GAMMA - 9]), [1, 2]), 2);
    // El rojo y el azul se separan entre sí, pero no del verde.
    let data = convert([GAMMA - 5, GAMMA, GAMMA + 5]);
    assert_eq!(separation(&data, [0, 1]), 1);
    assert_eq!(separation(&data, [1, 2]), 1);
    assert_eq!(separation(&data, [0, 2]), 2);
}

/// Los mismos casos con transparencia, que se compone después de convertir.
#[test]
fn neutral_pages_with_transparency_stay_gray_after_a_profile() {
    let alpha = |value: u8| 255 - value / 4;
    let rgba = |data: &[u8]| -> Vec<u8> {
        data.chunks(3)
            .zip(0..=255)
            .flat_map(|(pixel, value)| [pixel[0], pixel[1], pixel[2], alpha(value)])
            .collect()
    };
    let load_with = |data: Vec<u8>, profile: &[u8]| {
        let png = Png::new(256, 1, RGBA, 8, data.clone()).with_profile(profile);
        let webp = riff(&[
            (b"VP8X", &vp8x(0b11_0000, 256, 1)),
            (b"ICCP", profile),
            (b"VP8L", &vp8l(256, 1, &data)),
        ]);
        [png.bytes(), webp].map(|bytes| pixels(&bytes))
    };
    let adobe = rgb_profile(ADOBE_RGB, &gamma_curve(GAMMA));
    let expected: Vec<u8> = (0..=255)
        .map(|value| {
            let opacity = f64::from(alpha(value)) / 255.0;
            (gamma_to_srgb(value, GAMMA) * opacity + 255.0 * (1.0 - opacity)).round() as u8
        })
        .collect();
    for (_, _, format, data) in load_with(rgba(&all_grays()), &adobe) {
        assert_eq!(format, PixelFormat::Gray8);
        assert_near(&data, &expected, 1);
    }

    let mut colored = all_grays();
    colored[3 * 90] += 1;
    for (_, _, format, _) in load_with(rgba(&colored), &adobe) {
        assert_eq!(format, PixelFormat::Rgb8);
    }
    let tinting = tinting_profile([461, GAMMA, GAMMA]);
    for (_, _, format, _) in load_with(rgba(&all_grays()), &tinting) {
        assert_eq!(format, PixelFormat::Rgb8);
    }
}

/// El gris se convierte con su curva y sigue siendo gris.
#[test]
fn gray_profiles_keep_the_page_gray() {
    let profile = gray_profile(linear_curve());
    let values = [0, 1, 40, 128, 255];
    let expected =
        values.map(|value| (srgb_encode(f64::from(value) / 255.0) * 255.0).round() as u8);
    let png = Png::new(5, 1, GRAY, 8, values.to_vec()).with_profile(&profile);
    let jpeg = Jpeg::flat(40, 8, 1, |_, x, _| values[x]).sequential();
    let jpeg = with_segments(&jpeg, &icc_segments(&profile, 1));
    for bytes in [png.bytes(), jpeg] {
        let page = load(&bytes).unwrap();
        let image = page.image.as_image();
        assert_eq!(page.profile, ProfileOutcome::Converted);
        assert_eq!(image.format(), PixelFormat::Gray8);
        let step = image.size().width() as usize / 5;
        let row: Vec<u8> = image.view().data()[..5 * step]
            .iter()
            .step_by(step)
            .copied()
            .collect();
        assert_near(&row, &expected, 1);
    }
}

/// 16 bits se convierten antes de reducirse: entre dos valores contiguos de
/// 8 bits de una curva lineal hay 12 niveles de sRGB que se perderían.
#[test]
fn sixteen_bits_are_converted_before_rounding() {
    let samples: Vec<u16> = (0..=64).map(|step| step * 4).collect();
    let data = samples
        .iter()
        .flat_map(|sample| sample.to_be_bytes())
        .collect();
    let png = Png::new(65, 1, GRAY, 16, data).with_profile(&gray_profile(linear_curve()));
    let expected: Vec<u8> = samples
        .iter()
        .map(|&sample| (srgb_encode(f64::from(sample) / 65_535.0) * 255.0).round() as u8)
        .collect();
    assert_eq!(expected[64], 13);
    assert_near(&pixels(&png.bytes()).3, &expected, 1);
}

/// Componer antes de convertir daría otro valor: 0,5 lineal es 188, y su
/// mezcla al 50 % con blanco, 222. Al revés saldría 225.
#[test]
fn transparency_is_composed_after_the_conversion() {
    let png =
        Png::new(1, 1, GRAY_ALPHA, 8, vec![128, 128]).with_profile(&gray_profile(linear_curve()));
    assert_eq!(pixels(&png.bytes()).3, [221]);
}

/// Tabla en lugar de matriz: 2×2×2 nodos con el XYZ de los colorantes
/// permutados y curvas identidad. Entre nodos es lineal, así que el resultado
/// es la suma de colorantes y se conoce para cualquier valor.
fn rotated_table() -> Vec<u8> {
    let [red, green, blue] = SRGB_COLORANTS;
    let mut table = b"mft2\0\0\0\0\x03\x03\x02\0".to_vec();
    for row in 0..3 {
        for column in 0..3 {
            let one = 65_536 * i32::from(row == column);
            table.extend_from_slice(&one.to_be_bytes());
        }
    }
    table.extend_from_slice(&[0, 2, 0, 2]);
    let identity = [0, 0, 0xFF, 0xFF].repeat(3);
    table.extend_from_slice(&identity);
    for node in 0..8_u8 {
        for axis in 0..3 {
            // Entradas en orden rojo, verde, azul; el azul varía más rápido.
            let sum: f64 = [(4, green), (2, blue), (1, red)]
                .into_iter()
                .filter(|(bit, _)| node & bit != 0)
                .map(|(_, colorant)| colorant[axis])
                .sum();
            // XYZ de 16 bits: 1,0 es 0x8000.
            table.extend_from_slice(&((sum * 32_768.0).round() as u16).to_be_bytes());
        }
    }
    table.extend_from_slice(&identity);
    table
}

#[test]
fn profiles_with_lookup_tables_are_converted() {
    let table = rotated_table();
    let encode = |value: u8| (srgb_encode(f64::from(value) / 255.0) * 255.0).round() as u8;
    for signature in [b"A2B0", b"A2B1"] {
        let profile = icc(b"RGB ", &[(signature, table.clone())]);
        let png = Png::new(1, 1, RGB, 8, vec![200, 100, 50]).with_profile(&profile);
        let page = load(&png.bytes()).unwrap();
        assert_eq!(page.profile, ProfileOutcome::Converted);
        assert_near(
            page.image.as_image().view().data(),
            &[encode(50), encode(200), encode(100)],
            2,
        );
    }
}

#[test]
fn unusable_profiles_are_reported_and_treated_as_srgb() {
    let data = [200, 100, 50, 0, 255, 128, 10, 20, 240];
    let good = rotated_profile();
    let mut without_signature = good.clone();
    without_signature[36] = b'x';
    let mut too_many_tags = good.clone();
    too_many_tags[128..132].copy_from_slice(&101_u32.to_be_bytes());
    let mut outside = good.clone();
    // Desplazamiento de la primera etiqueta.
    outside[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
    let mut longer = good.clone();
    longer[..4].copy_from_slice(&(good.len() as u32 + 1).to_be_bytes());
    for (name, profile) in [
        // Tres canales que no son RGB: `moxcms` los convertiría.
        ("YCbCr", icc(b"YCbr", &[(b"A2B0", rotated_table())])),
        ("tamaño declarado mayor", longer),
        ("texto", b"esto no es un perfil".to_vec()),
        ("cortado", good[..good.len() - 1].to_vec()),
        ("solo cabecera", good[..128].to_vec()),
        ("sin firma", without_signature),
        ("demasiadas etiquetas", too_many_tags),
        ("etiqueta fuera", outside),
        ("de gris", gray_profile(linear_curve())),
        ("CMYK", icc(b"CMYK", &[])),
        ("sin etiquetas", icc(b"RGB ", &[])),
    ] {
        for bytes in with_profile(&data, &profile) {
            assert_eq!(
                three_pixels(&bytes),
                (data, ProfileOutcome::Damaged),
                "{name}"
            );
        }
    }
    // Un perfil RGB en una página gris.
    let gray = Png::new(1, 1, GRAY, 8, vec![90]).with_profile(&good);
    let page = load(&gray.bytes()).unwrap();
    assert_eq!(page.profile, ProfileOutcome::Damaged);
    assert_eq!(page.image.as_image().view().data(), [90]);
}

#[test]
fn damaged_profile_containers_are_reported() {
    let profile = rotated_profile();
    let plain = Png::new(1, 1, RGB, 8, vec![1, 2, 3]);
    let good = plain.with_profile(&profile).bytes();
    let at = position(&good, b"iCCP");
    let mut wrong_sum = good.clone();
    wrong_sum[at + 40] ^= 1;
    let mut not_zlib = Png::new(1, 1, RGB, 8, vec![1, 2, 3]);
    not_zlib = not_zlib.with(b"iCCP", b"icc\0\0basura");

    let jpeg = Jpeg::flat(8, 8, 1, |_, _, _| 60).sequential();
    let gray = gray_profile(linear_curve());
    let segments = icc_segments(&gray, 3);
    let mut wrong_total = segments.clone();
    wrong_total[2][17] = 4;
    let without = |index: usize| {
        let mut segments = segments.clone();
        segments.remove(index);
        with_segments(&jpeg, &segments)
    };
    for bytes in [
        wrong_sum,
        not_zlib.bytes(),
        without(0),
        without(1),
        without(2),
        with_segments(&jpeg, &[segments.concat(), segments[1].clone()]),
        with_segments(&jpeg, &wrong_total),
        with_segments(&jpeg, &[jpeg_segment(0xE2, b"ICC_PROFILE\0\x01")]),
    ] {
        assert_eq!(load(&bytes).unwrap().profile, ProfileOutcome::Damaged);
    }
    // Las partes desordenadas son válidas.
    let mut shuffled = segments;
    shuffled.rotate_left(1);
    let page = load(&with_segments(&jpeg, &shuffled)).unwrap();
    assert_eq!(page.profile, ProfileOutcome::Converted);
}

#[test]
fn profiles_over_the_limit_are_reported_as_damaged() {
    let data = [200, 100, 50, 0, 255, 128, 10, 20, 240];
    let profile = rotated_profile();
    for bytes in with_profile(&data, &profile) {
        for (limit, expected) in [
            // El bloque de PNG ocupa algo más que el perfil: nombre, CRC y zlib.
            (profile.len() + 64, ProfileOutcome::Converted),
            (profile.len() - 1, ProfileOutcome::Damaged),
        ] {
            let limits = Limits {
                profile: limit,
                ..LIMITS
            };
            assert_eq!(load_with(&bytes, &limits).unwrap().profile, expected);
        }
    }
}

/// Un texto mal formado no impide convertir el color.
#[test]
fn unrelated_tags_do_not_spoil_a_profile() {
    let [red, green, blue] = SRGB_COLORANTS;
    let mut tags = vec![
        (b"desc", b"desc\0\0\0\0\xFF\xFF\xFF\xFF".to_vec()),
        (b"cprt", b"mluc".to_vec()),
        (b"rXYZ", xyz(green)),
        (b"gXYZ", xyz(blue)),
        (b"bXYZ", xyz(red)),
    ];
    for signature in [b"rTRC", b"gTRC", b"bTRC"] {
        tags.push((signature, srgb_curve()));
    }
    let png = Png::new(1, 1, RGB, 8, vec![200, 100, 50]).with_profile(&icc(b"RGB ", &tags));
    let page = load(&png.bytes()).unwrap();
    assert_eq!(page.profile, ProfileOutcome::Converted);
    assert_near(page.image.as_image().view().data(), &[50, 200, 100], 1);
}

/// El perfil es válido y las etiquetas de más también: solo cambia cuántas hay.
#[test]
fn profiles_can_have_a_hundred_tags() {
    let with_tags = |count: usize| {
        let names: Vec<[u8; 4]> = (0..count - 6)
            .map(|index| {
                [
                    b'x',
                    b'0',
                    b'0' + (index / 10) as u8,
                    b'0' + (index % 10) as u8,
                ]
            })
            .collect();
        let mut tags: Vec<(&[u8; 4], Vec<u8>)> =
            names.iter().map(|name| (name, xyz([0.0; 3]))).collect();
        let [red, green, blue] = SRGB_COLORANTS;
        tags.extend([
            (b"rXYZ", xyz(green)),
            (b"gXYZ", xyz(blue)),
            (b"bXYZ", xyz(red)),
        ]);
        for signature in [b"rTRC", b"gTRC", b"bTRC"] {
            tags.push((signature, srgb_curve()));
        }
        assert_eq!(tags.len(), count);
        let png = Png::new(1, 1, RGB, 8, vec![200, 100, 50]).with_profile(&icc(b"RGB ", &tags));
        let page = load(&png.bytes()).unwrap();
        (page.profile, page.image.as_image().view().data().to_vec())
    };
    let (outcome, data) = with_tags(100);
    assert_eq!(outcome, ProfileOutcome::Converted);
    assert_near(&data, &[50, 200, 100], 1);
    assert_eq!(
        with_tags(101),
        (ProfileOutcome::Damaged, vec![200, 100, 50])
    );
}

/// Vale la primera de cada etiqueta: la segunda daría otros colores.
#[test]
fn repeated_profile_tags_are_ignored() {
    let [red, green, blue] = SRGB_COLORANTS;
    let mut tags = Vec::new();
    for colorants in [[green, blue, red], [red, green, blue]] {
        for (signature, colorant) in [b"rXYZ", b"gXYZ", b"bXYZ"].into_iter().zip(colorants) {
            tags.push((signature, xyz(colorant)));
        }
    }
    for curve in [srgb_curve(), linear_curve()] {
        for signature in [b"rTRC", b"gTRC", b"bTRC"] {
            tags.push((signature, curve.clone()));
        }
    }
    let png = Png::new(1, 1, RGB, 8, vec![200, 100, 50]).with_profile(&icc(b"RGB ", &tags));
    assert_near(&pixels(&png.bytes()).3, &[50, 200, 100], 1);
}
