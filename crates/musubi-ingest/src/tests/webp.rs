use musubi_domain::stages::ingest::UnsupportedVariant;

use super::*;
use crate::{vp8l, webp};

const ANIMATION: u8 = 0b10;
const ALPHA: u8 = 0b1_0000;

#[test]
fn lossless_images_decode_to_known_pixels() {
    let mut random = Random(2);
    let color = random.bytes(9 * 7 * 3);
    assert_eq!(
        pixels(&webp_lossless(9, 7, &color)),
        (9, 7, PixelFormat::Rgb8, color)
    );
}

/// Con y sin contenedor extendido, 100·51/255 + 204 = 224.
#[test]
fn transparency_is_composed_over_white() {
    let data = [100, 0, 255, 51, 9, 8, 7, 255];
    let simple = webp_lossless(2, 1, &data);
    let extended = riff(&[(b"VP8X", &vp8x(ALPHA, 2, 1)), (b"VP8L", &vp8l(2, 1, &data))]);
    for bytes in [simple, extended] {
        assert_eq!(pixels(&bytes).3, [224, 204, 255, 9, 8, 7]);
    }
}

/// WEBP no tiene formato gris: una página gris llega siempre en RGB.
#[test]
fn colorless_images_are_stored_as_gray() {
    let mut random = Random(12);
    let gray = random.bytes(23 * 11);
    let color: Vec<u8> = gray.iter().flat_map(|&sample| [sample; 3]).collect();
    assert_eq!(
        pixels(&webp_lossless(23, 11, &color)),
        (23, 11, PixelFormat::Gray8, gray)
    );
    let transparent = [100, 100, 100, 51, 9, 200, 30, 0];
    assert_eq!(
        pixels(&webp_lossless(2, 1, &transparent)),
        (2, 1, PixelFormat::Gray8, vec![224, 255])
    );
}

/// Luma y croma en el centro de su intervalo: (128 - 16)·1,164 = 130,4.
#[test]
fn lossy_images_are_supported() {
    let frame = vp8(40, 24, [64, 256]);
    let simple = riff(&[(b"VP8 ", &frame)]);
    let (width, height, format, data) = pixels(&simple);
    assert_eq!((width, height, format), (40, 24, PixelFormat::Gray8));
    assert_near(&data, &[130; 40 * 24], 3);

    // Transparencia sin comprimir: la mitad opaca y la mitad transparente.
    let mut alpha = vec![0];
    alpha.extend((0..40 * 24).map(|index| if index < 40 * 12 { 255 } else { 0 }));
    let transparent = riff(&[
        (b"VP8X", &vp8x(ALPHA, 40, 24)),
        (b"ALPH", &alpha),
        (b"VP8 ", &frame),
    ]);
    let data = pixels(&transparent).3;
    let (opaque, white) = data.split_at(40 * 12);
    assert_near(opaque, &[130; 40 * 12], 3);
    assert!(white.iter().all(|&sample| sample == 255));
}

/// Un contenedor animado mínimo y con la estructura correcta.
#[test]
fn animated_images_are_unsupported() {
    let animated = Err(PageFailure::Unsupported(UnsupportedVariant::Animated));
    let image = vp8l(1, 1, &[1, 2, 3]);
    let mut frame = vec![0; 16];
    frame.extend_from_slice(b"VP8L");
    frame.extend_from_slice(&(image.len() as u32).to_le_bytes());
    frame.extend_from_slice(&image);
    let file = riff(&[
        (b"VP8X", &vp8x(ANIMATION, 1, 1)),
        (b"ANIM", &[0; 6]),
        (b"ANMF", &frame),
    ]);
    assert_eq!(load(&file), animated);
    // Los bloques bastan aunque la cabecera no lo declare, y al revés.
    let undeclared = riff(&[(b"VP8X", &vp8x(0, 1, 1)), (b"ANMF", &frame)]);
    assert_eq!(load(&undeclared), animated);
    let declared = riff(&[(b"VP8X", &vp8x(ANIMATION, 1, 1)), (b"VP8L", &image)]);
    assert_eq!(load(&declared), animated);

    // La palabra dentro de otro bloque no cuenta.
    let text = riff(&[
        (b"VP8X", &vp8x(0, 1, 1)),
        (b"VP8L", &image),
        (b"note", b"ANIM ANMF"),
    ]);
    assert_eq!(pixels(&text).3, [1, 2, 3]);
}

#[test]
fn the_declared_container_length_must_be_present() {
    let mut random = Random(4);
    let bytes = webp_lossless(16, 16, &random.bytes(16 * 16 * 3));
    assert!(load(&bytes).is_ok());
    for missing in [1, 2, 9, bytes.len() / 2] {
        assert_eq!(
            load(&bytes[..bytes.len() - missing]),
            Err(DAMAGED),
            "{missing}"
        );
    }
    // Declara menos de lo que ocupa su bloque.
    let mut short = bytes.clone();
    let declared = u32::from_le_bytes(short[4..8].try_into().unwrap());
    short[4..8].copy_from_slice(&(declared - 4).to_le_bytes());
    assert_eq!(load(&short), Err(DAMAGED));
    // Lo que haya detrás del contenedor se ignora.
    let extended = [bytes.as_slice(), b"resto"].concat();
    assert_eq!(pixels(&extended), pixels(&bytes));
}

/// Las longitudes del contenedor se ajustan al corte: solo lo detecta el
/// decodificador.
#[test]
fn cut_image_data_is_damage_even_if_the_container_is_consistent() {
    let mut random = Random(6);
    let image = vp8l(24, 24, &random.bytes(24 * 24 * 3));
    for length in (5..image.len() - 4).step_by(37) {
        let file = riff(&[(b"VP8L", &image[..length])]);
        assert_eq!(load(&file), Err(DAMAGED), "{length}");
    }
    assert_eq!(
        load(&riff(&[(b"VP8 ", &vp8(160, 160, [64, 0]))])),
        Err(DAMAGED)
    );
    let mut cut = vp8(160, 160, [64, 0]);
    cut.truncate(20);
    assert_eq!(load(&riff(&[(b"VP8 ", &cut)])), Err(DAMAGED));
}

/// El decodificador reservaría la imagen del fotograma antes de compararla con
/// el lienzo.
#[test]
fn the_frame_must_match_the_canvas() {
    let canvas = vp8x(0, 1, 1);
    for (kind, frame) in [
        (b"VP8 ", vp8(16_383, 16_383, [64, 64])),
        (b"VP8L", vp8l(2, 1, &[0; 6])),
    ] {
        let file = riff(&[(b"VP8X", &canvas), (kind, &frame)]);
        assert_eq!(load(&file), Err(DAMAGED));
    }
}

#[test]
fn oversized_dimensions_are_rejected_before_decoding() {
    let file = riff(&[(b"VP8 ", &vp8(16_383, 16_383, [64, 64]))]);
    assert_eq!(load(&file), Err(PageFailure::TooLarge));

    // La transparencia cuenta: es lo que se decodifica.
    let opaque = webp_lossless(3, 2, &[9; 18]);
    let transparent = webp_lossless(3, 2, &[9; 24]);
    for (bytes, size) in [(opaque, 18), (transparent, 24)] {
        for (image, expected) in [(size, None), (size - 1, Some(PageFailure::TooLarge))] {
            let limits = Limits { image, ..LIMITS };
            assert_eq!(load_with(&bytes, &limits).err(), expected);
        }
    }
}

#[test]
fn containers_without_exactly_one_image_are_damaged() {
    let image = vp8l(1, 1, &[1, 2, 3]);
    for chunks in [
        &[][..],
        &[(b"VP8X", vp8x(0, 1, 1))],
        &[(b"VP8L", image.clone()), (b"VP8L", image.clone())],
        &[(b"VP8L", image.clone()), (b"VP8X", vp8x(0, 1, 1))],
    ] {
        let chunks: Vec<(&[u8; 4], &[u8])> = chunks
            .iter()
            .map(|(kind, data): &(&[u8; 4], Vec<u8>)| (*kind, data.as_slice()))
            .collect();
        assert_eq!(load(&riff(&chunks)), Err(DAMAGED));
    }
}

/// Cada bloque de 16×16 usa otro grupo y su rojo es el número del grupo.
#[test]
fn images_with_many_code_groups_are_supported() {
    let stream = vp8l_groups(832, 800, 16, 2_600);
    let expected: Vec<u8> = (0..832 * 800)
        .flat_map(|index| {
            let block = index / 832 / 16 * 52 + index % 832 / 16;
            [((2_599 + block) % 2_600) as u8, 0, 0]
        })
        .collect();
    let file = riff(&[(b"VP8L", &vp8l_chunk(832, 800, &stream))]);
    assert!(pixels(&file) == (832, 800, PixelFormat::Rgb8, expected));
}

/// El límite se aplica al flujo que se va a decodificar, sea la imagen o la
/// transparencia, y nunca a uno que se ignora.
#[test]
fn the_code_group_limit_is_inclusive() {
    let stream = vp8l_groups(9, 5, 4, 300);
    let image = riff(&[(b"VP8L", &vp8l_chunk(9, 5, &stream))]);
    let alpha = [&[1], stream.as_slice()].concat();
    let with_alpha = |flags| {
        riff(&[
            (b"VP8X", &vp8x(flags, 9, 5)),
            (b"ALPH", &alpha),
            (b"VP8 ", &vp8(9, 5, [64, 64])),
        ])
    };
    let load_with_groups = |bytes: &[u8], code_groups| {
        let limits = Limits {
            code_groups,
            ..LIMITS
        };
        load_with(bytes, &limits).err()
    };
    for bytes in [&image, &with_alpha(ALPHA)] {
        assert_eq!(load_with_groups(bytes, 300), None);
        assert_eq!(load_with_groups(bytes, 299), Some(PageFailure::TooLarge));
    }
    assert_eq!(load_with_groups(&with_alpha(0), 299), None);
    // Un flujo sin varios grupos tiene uno.
    let single = webp_lossless(3, 3, &[7; 27]);
    assert_eq!(load_with_groups(&single, 1), None);
    assert_eq!(load_with_groups(&single, 0), Some(PageFailure::TooLarge));
}

/// Imagen auxiliar de `count` píxeles con caché de color, copias con y sin bits
/// adicionales y longitudes de código repetidas. El primer píxel vale `red` y
/// 3 en el verde, y los demás lo repiten o son 0.
fn auxiliary_image(writer: &mut Vp8lWriter, count: usize, red: usize) {
    // Caché de 4 colores.
    writer.bits(1, 1);
    writer.bits(2, 4);
    // Verde: 0, 3, copias de 2 y de 7 u 8, y el color 1 de la caché.
    let mut green = [0; 256 + 24 + 4];
    for (symbol, length) in [(0, 1), (281, 2), (3, 3), (257, 4), (261, 4)] {
        green[symbol] = length;
    }
    writer.lengths(&green);
    // Rojo: longitudes «3», «repite 3 veces», «3 ceros», «11 ceros», «2» y «2».
    writer.bits(0, 1);
    writer.bits(5, 4);
    for length in [3, 3, 0, 0, 2, 2, 0, 0, 2] {
        writer.bits(length, 3);
    }
    writer.bits(1, 1);
    writer.bits(1, 3);
    writer.bits(6 - 2, 4);
    writer.code(0b01, 2);
    writer.code(0b10, 2);
    writer.bits(0, 2);
    writer.code(0b110, 3);
    writer.bits(0, 3);
    writer.code(0b111, 3);
    writer.bits(0, 7);
    writer.code(0b00, 2);
    writer.code(0b00, 2);
    // Azul y alfa constantes. Distancias: símbolos 1 y 14, tras 12 ceros.
    writer.single(0);
    writer.single(0);
    writer.bits(0, 1);
    writer.bits(0, 4);
    for length in [0, 2, 2, 1] {
        writer.bits(length, 3);
    }
    writer.bits(1, 1);
    writer.bits(0, 3);
    writer.bits(4 - 2, 2);
    writer.code(0b10, 2);
    writer.code(0b0, 1);
    writer.code(0b11, 2);
    writer.bits(1, 7);
    writer.code(0b0, 1);

    // El primer píxel y otro a cero.
    writer.code(0b110, 3);
    writer.code(0b100 + red, 3);
    writer.code(0b0, 1);
    writer.code(0b100, 3);
    // Copia de 7 píxeles, uno atrás.
    writer.code(0b1111, 4);
    writer.bits(0, 1);
    writer.code(0, 1);
    // Copia de 2 píxeles, nueve atrás, y color de la caché.
    writer.code(0b1110, 4);
    writer.code(1, 1);
    writer.bits(0, 6);
    writer.code(0b10, 2);
    for _ in 0..count - 12 {
        writer.code(0b0, 1);
        writer.code(0b100, 3);
    }
}

/// Flujo de 70×9 con las cuatro transformaciones y 260 grupos.
fn elaborate_vp8l() -> Vec<u8> {
    let mut writer = Vp8lWriter::default();
    // Predictor en bloques de 8: 9×2.
    writer.bits(0b001, 3);
    writer.bits(1, 3);
    auxiliary_image(&mut writer, 18, 0);
    // Paleta de 3 colores: cada valor reúne 4 píxeles y quedan 18 por fila.
    writer.bits(0b111, 3);
    writer.bits(2, 8);
    writer.bits(0, 1);
    for _ in 0..5 {
        writer.single(0);
    }
    // Verde restado y color en bloques de 4: 5×3.
    writer.bits(0b101, 3);
    writer.bits(0b011, 3);
    writer.bits(0, 3);
    auxiliary_image(&mut writer, 15, 0);
    writer.bits(0, 1);

    // Caché de 16 colores y grupos en bloques de 4: 5×3.
    writer.bits(1, 1);
    writer.bits(4, 4);
    writer.bits(1, 1);
    writer.bits(0, 3);
    auxiliary_image(&mut writer, 15, 1);
    for _ in 0..260 {
        for _ in 0..5 {
            writer.deep();
        }
    }
    let mut stream = writer.finish();
    // Cuatro bits a cero por píxel.
    stream.resize(stream.len() + 18 * 9 / 2 + 1, 0);
    vp8l_chunk(70, 9, &stream)
}

/// El recorrido previo entiende todo lo que entiende el decodificador, que
/// valida el mismo flujo por su cuenta.
#[test]
fn code_groups_are_counted_after_every_kind_of_transform() {
    let file = riff(&[(b"VP8L", &elaborate_vp8l())]);
    for (code_groups, expected) in [(260, None), (259, Some(PageFailure::TooLarge))] {
        let limits = Limits {
            code_groups,
            ..LIMITS
        };
        assert_eq!(load_with(&file, &limits).err(), expected);
    }
}

/// Cualquier alteración o corte del flujo da un resultado, sin pánicos.
#[test]
fn altered_lossless_streams_never_panic() {
    let mut random = Random(0x8B);
    let image = elaborate_vp8l();
    for _ in 0..400 {
        let mut altered = image.clone();
        for _ in 0..1 + random.below(3) {
            // Los primeros bytes son los que decide el recorrido previo.
            let at = 5 + random.below(300);
            altered[at] = random.next() as u8;
        }
        let _ = load(&riff(&[(b"VP8L", &altered)]));
    }
    for length in 5..300 {
        assert_eq!(
            load(&riff(&[(b"VP8L", &image[..length])])),
            Err(DAMAGED),
            "{length}"
        );
    }
}

/// Manda el indicador del lienzo, igual que en el decodificador: sin él, la
/// transparencia del fotograma se ignora en lugar de componerse.
#[test]
fn transparency_that_the_canvas_does_not_declare_is_ignored() {
    let data = [100, 0, 255, 51, 9, 8, 7, 0];
    let file = riff(&[(b"VP8X", &vp8x(0, 2, 1)), (b"VP8L", &vp8l(2, 1, &data))]);
    assert_eq!(pixels(&file).3, [100, 0, 255, 9, 8, 7]);
}

/// El límite real, con los grupos completos.
#[test]
fn a_page_can_use_up_to_3072_code_groups() {
    let file = |groups| {
        let stream = vp8l_groups(1, 1, 4, groups);
        riff(&[(b"VP8L", &vp8l_chunk(1, 1, &stream))])
    };
    assert_eq!(load(&file(3_072)).err(), None);
    assert_eq!(load(&file(3_073)).err(), Some(PageFailure::TooLarge));
}

/// Una paleta reúne 8, 4, 2 o 1 píxeles en cada valor. De eso depende cuántos
/// bloques tiene la imagen de entropía: el último es el que tiene el índice más
/// alto, y detrás no queda nada que leer.
#[test]
fn palettes_reduce_the_width_of_the_entropy_image() {
    for (colors, reduced) in [
        (1, 18_usize),
        (2, 18),
        (3, 35),
        (4, 35),
        (5, 70),
        (16, 70),
        (17, 140),
        (256, 140),
    ] {
        let mut writer = Vp8lWriter::default();
        // Paleta de un solo color repetido, que no ocupa bits.
        writer.bits(0b111, 3);
        writer.bits(colors - 1, 8);
        writer.bits(0, 1);
        for _ in 0..5 {
            writer.single(0);
        }
        writer.bits(0, 1);
        // Sin caché de color. Grupos en bloques de 4×4.
        writer.bits(0, 1);
        writer.bits(1, 1);
        writer.bits(0, 3);
        writer.bits(0, 1);
        // Verde 0 o 3 y rojo 0 o 1, con un bit cada uno.
        writer.lengths(&[1, 0, 0, 1]);
        writer.lengths(&[1, 1]);
        for _ in 0..3 {
            writer.single(0);
        }
        let blocks = reduced.div_ceil(4) * 3;
        for _ in 0..blocks - 1 {
            writer.bits(0, 2);
        }
        writer.bits(0b11, 2);
        let counted = vp8l::code_groups(&writer.clone().finish(), 140, 9);
        assert_eq!(counted, Some(260), "{colors}");

        // El decodificador acepta el mismo flujo con sus 260 grupos.
        for _ in 0..260 * 5 {
            writer.single(0);
        }
        let file = riff(&[(b"VP8L", &vp8l_chunk(140, 9, &writer.finish()))]);
        assert!(load(&file).is_ok(), "{colors}");
    }
}

/// 160×160 opaca: 76 800 bytes de imagen y 38 400 de sus planos.
#[test]
fn the_memory_of_lossy_images_is_limited() {
    let frame = vp8(160, 160, [2_000, 5_001]);
    let file = riff(&[(b"VP8 ", &frame)]);
    let needed = file.len() + 76_800 + 38_400 + 4 * frame.len();
    for (lossy_memory, expected) in [(needed, None), (needed - 1, Some(PageFailure::TooLarge))] {
        let limits = Limits {
            lossy_memory,
            ..LIMITS
        };
        assert_eq!(load_with(&file, &limits).err(), expected);
    }

    // Con el límite real y la imagen opaca más grande: hasta 58 MiB de datos
    // en un archivo de 128 y 72 en uno sin nada más. Los datos empiezan por un valor
    // que el decodificador rechaza, para no decodificar 44 megapíxeles.
    const MIB: usize = 1024 * 1024;
    for (data, padded, expected) in [
        (57 * MIB, true, DAMAGED),
        (59 * MIB, true, PageFailure::TooLarge),
        (72 * MIB, false, DAMAGED),
        (74 * MIB, false, PageFailure::TooLarge),
    ] {
        let mut frame = vp8(6_688, 6_688, [64, data]);
        frame[10] = 0xFF;
        let mut file = riff(&[(b"VP8 ", &frame)]);
        if padded {
            file.resize(128 * MIB, 0);
        }
        assert_eq!(webp::decode(&file, &LIMITS).err(), Some(expected), "{data}");
    }
}
