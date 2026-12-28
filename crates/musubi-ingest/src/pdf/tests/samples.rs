//! Imágenes a las que les faltan datos, que PDFium rellena sin avisar.

use std::collections::HashMap;
use std::io::{self, Write};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use lopdf::{Object, StringFormat};

use super::extraction::ascii85;
use super::*;
use crate::pdf::filters;
use crate::testing::{SRGB_COLORANTS, gray_profile, rgb_profile, srgb_curve};

const WIDTH: usize = 61;
const HEIGHT: usize = 40;

/// Espacio de color con sus componentes y los bits de cada una.
struct Kind {
    name: &'static str,
    space: Option<Object>,
    components: usize,
    bits: usize,
}

impl Kind {
    fn row(&self) -> usize {
        (WIDTH * self.components * self.bits).div_ceil(8)
    }

    fn image(&self, filters: &[&str], data: Vec<u8>) -> Stream {
        let space = self.space.clone().unwrap_or(Object::Null);
        let mut image = image(WIDTH, HEIGHT, space, self.bits as i64, data);
        if self.space.is_none() {
            image.dict.remove(b"ColorSpace");
            image.dict.set("ImageMask", true);
        }
        if !filters.is_empty() {
            let filters: Vec<Object> = filters.iter().map(|&name| name.into()).collect();
            image.dict.set("Filter", filters);
        }
        image
    }
}

fn kinds(pdf: &mut Pdf) -> Vec<Kind> {
    let mut icc = |components: i64, profile| -> Object {
        let profile = pdf.add(Stream::new(dictionary! { "N" => components }, profile));
        vec!["ICCBased".into(), profile.into()].into()
    };
    let gray_icc = icc(1, gray_profile(srgb_curve()));
    let rgb_icc = icc(3, rgb_profile(SRGB_COLORANTS, &srgb_curve()));
    let mut kinds = Vec::new();
    for (name, space, components, depths) in [
        ("gris", "DeviceGray".into(), 1, [1, 2, 4, 8, 16].as_slice()),
        ("gris con perfil", gray_icc, 1, &[1, 2, 4, 8, 16]),
        ("RGB", "DeviceRGB".into(), 3, &[1, 2, 4, 8]),
        ("RGB con perfil", rgb_icc, 3, &[1, 2, 4, 8]),
        ("CMYK", "DeviceCMYK".into(), 4, &[1, 2, 4, 8]),
    ] {
        for &bits in depths {
            let space: Object = Object::clone(&space);
            kinds.push(Kind {
                name,
                space: Some(space),
                components,
                bits,
            });
        }
    }
    for bits in [1, 2, 4, 8] {
        // Todos los colores son distintos.
        let palette = (0..1_usize << bits).flat_map(|i| [i as u8, 255 - i as u8, 7]);
        let palette = Object::String(palette.collect(), StringFormat::Hexadecimal);
        let last = (1_i64 << bits) - 1;
        let space = vec!["Indexed".into(), "DeviceRGB".into(), last.into(), palette];
        kinds.push(Kind {
            name: "indexada",
            space: Some(space.into()),
            components: 1,
            bits,
        });
    }
    kinds.push(Kind {
        name: "plantilla",
        space: None,
        components: 1,
        bits: 1,
    });
    kinds
}

/// Otros espacios, en los que no siempre se sabría si faltan datos.
fn other_kinds(pdf: &mut Pdf) -> Vec<Kind> {
    let white = || numbers(&[0.9505, 1.0, 1.089]);
    // De una tinta a RGB, y de dos.
    let tint = dictionary! {
        "FunctionType" => 2, "Domain" => numbers(&[0.0, 1.0]), "N" => 1,
        "C0" => numbers(&[1.0, 1.0, 1.0]), "C1" => numbers(&[0.2, 0.0, 0.4]),
    };
    let tints = dictionary! {
        "FunctionType" => 4, "Domain" => numbers(&[0.0, 1.0, 0.0, 1.0]),
        "Range" => numbers(&[0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
    };
    let tints = pdf.add(Stream::new(tints, b"{ 2 copy mul }".to_vec()));
    let separation = vec![
        "Separation".into(),
        "Ink".into(),
        "DeviceRGB".into(),
        tint.into(),
    ];
    let names = Object::from(vec!["Ink".into(), "Gold".into()]);
    let device_n = vec!["DeviceN".into(), names, "DeviceRGB".into(), tints.into()];
    // PDFium usa la alternativa: el perfil no es de verdad.
    let profile = dictionary! { "N" => 4, "Alternate" => "DeviceCMYK" };
    let profile = pdf.add(Stream::new(profile, vec![0; 200]));
    let calibrated = |name: &str| vec![name.into(), dictionary! { "WhitePoint" => white() }.into()];
    [
        ("tinta", separation.clone(), 1, 4),
        ("tinta", separation, 1, 8),
        ("dos tintas", device_n, 2, 8),
        (
            "CMYK con perfil",
            vec!["ICCBased".into(), profile.into()],
            4,
            8,
        ),
        ("gris calibrado", calibrated("CalGray"), 1, 8),
        ("RGB calibrado", calibrated("CalRGB"), 3, 8),
        ("Lab", calibrated("Lab"), 3, 8),
    ]
    .map(|(name, space, components, bits)| Kind {
        name,
        space: Some(space.into()),
        components,
        bits,
    })
    .into_iter()
    .chain([Kind {
        name: "RGB",
        space: Some("DeviceRGB".into()),
        components: 3,
        bits: 16,
    }])
    .collect()
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn run_length(data: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut rest = data;
    while let Some(&first) = rest.first() {
        let run = rest
            .iter()
            .take(128)
            .take_while(|&&byte| byte == first)
            .count();
        if run > 1 {
            encoded.extend_from_slice(&[(257 - run) as u8, first]);
            rest = &rest[run..];
        } else {
            let count = rest.len().min(5);
            encoded.push(count as u8 - 1);
            encoded.extend_from_slice(&rest[..count]);
            rest = &rest[count..];
        }
    }
    encoded.push(128);
    encoded
}

/// Con el `EarlyChange` dado. PDFium comprueba que es correcto.
fn lzw(data: &[u8], early_change: usize) -> Vec<u8> {
    let (mut encoded, mut buffer, mut count) = (Vec::new(), 0_u32, 0);
    let mut write = |code: usize, width: u32| {
        buffer = buffer << width | code as u32;
        count += width;
        while count >= 8 {
            count -= 8;
            encoded.push((buffer >> count) as u8);
        }
    };
    let mut table = HashMap::new();
    let mut width = 9;
    write(256, width);
    let mut current: Vec<u8> = Vec::new();
    let code = |table: &HashMap<Vec<u8>, usize>, text: &[u8]| match text {
        &[byte] => usize::from(byte),
        text => table[text],
    };
    for &byte in data {
        let mut longer = current.clone();
        longer.push(byte);
        if longer.len() == 1 || table.contains_key(&longer) {
            current = longer;
            continue;
        }
        write(code(&table, &current), width);
        table.insert(longer, 258 + table.len());
        // El decodificador va una entrada por detrás.
        width = ((257 + table.len() + early_change).ilog2() + 1).max(9);
        if table.len() == 4_094 - 258 {
            write(256, width);
            table.clear();
            width = 9;
        }
        current = vec![byte];
    }
    if !current.is_empty() {
        write(code(&table, &current), width);
    }
    write(257, width);
    write(0, 7);
    encoded
}

/// Añade a cada fila un predictor PNG, uno de cada tipo.
fn predicted(data: &[u8], row: usize, unit: usize) -> Vec<u8> {
    let at = |row_index: Option<usize>, column: Option<usize>| match (row_index, column) {
        (Some(index), Some(column)) => data[index * row + column],
        _ => 0,
    };
    let mut encoded = Vec::new();
    for index in 0..data.len() / row {
        encoded.push((index % 5) as u8);
        for column in 0..row {
            let (above, before) = (index.checked_sub(1), column.checked_sub(unit));
            let left = i32::from(at(Some(index), before));
            let up = i32::from(at(above, Some(column)));
            let corner = i32::from(at(above, before));
            let estimate = left + up - corner;
            let distances = [left, up, corner].map(|value| (estimate - value).abs());
            let paeth = match distances {
                [a, b, c] if a <= b && a <= c => left,
                [_, b, c] if b <= c => up,
                _ => corner,
            };
            let prediction = [0, left, up, (left + up) / 2, paeth][index % 5];
            encoded.push(at(Some(index), Some(column)).wrapping_sub(prediction as u8));
        }
    }
    encoded
}

fn page(image: Stream) -> Page {
    Page::covered(WIDTH as f64, HEIGHT as f64, image)
}

/// Diferencia con el valor anterior de la fila, como el predictor TIFF de 1 y de
/// 8 bits por componente.
fn differences(data: &[u8], kind: &Kind) -> Vec<u8> {
    let mut encoded = data.to_vec();
    for (row, encoded) in data.chunks(kind.row()).zip(encoded.chunks_mut(kind.row())) {
        if kind.bits == 8 {
            for column in kind.components..row.len() {
                encoded[column] = row[column].wrapping_sub(row[column - kind.components]);
            }
        } else {
            let bit = |at: usize| row[at / 8] >> (7 - at % 8) & 1;
            for at in 1..WIDTH * kind.components {
                encoded[at / 8] ^= bit(at - 1) << (7 - at % 8);
            }
        }
    }
    encoded
}

fn with_parms(mut image: Stream, parms: lopdf::Dictionary) -> Stream {
    image
        .dict
        .set("DecodeParms", vec![Object::Dictionary(parms)]);
    image
}

fn predictor(kind: &Kind, predictor: i64) -> lopdf::Dictionary {
    dictionary! {
        "Predictor" => predictor, "Columns" => WIDTH as i64,
        "Colors" => kind.components as i64, "BitsPerComponent" => kind.bits as i64,
    }
}

/// Los mismos datos con todos los filtros. `cut` acorta los datos de cada uno.
fn encodings(kind: &Kind, data: &[u8], cut: impl Fn(&[u8]) -> Vec<u8>) -> Vec<(String, Stream)> {
    let plain = cut(data);
    let mut images: Vec<_> = [
        (&[][..], plain.clone()),
        (&["FlateDecode"], deflate(&plain)),
        (&["LZWDecode"], lzw(&plain, 1)),
        (&["RL"], run_length(&plain)),
        (&["RunLengthDecode"], run_length(&plain)),
        (&["ASCII85Decode"], ascii85(&plain)),
        (&["A85", "Fl"], ascii85(&deflate(&plain))),
    ]
    .into_iter()
    .map(|(filters, data)| (format!("{filters:?}"), kind.image(filters, data)))
    .collect();
    let late = kind.image(&["LZWDecode"], lzw(&plain, 0));
    images.push((
        "LZW tardío".into(),
        with_parms(late, dictionary! { "EarlyChange" => 0 }),
    ));
    let unit = (kind.components * kind.bits).div_ceil(8);
    let png = cut(&predicted(data, kind.row(), unit));
    let png = kind.image(&["FlateDecode"], deflate(&png));
    images.push(("predictor PNG".into(), with_parms(png, predictor(kind, 15))));
    if matches!(kind.bits, 1 | 8) {
        let tiff = kind.image(&["FlateDecode"], deflate(&cut(&differences(data, kind))));
        images.push((
            "predictor TIFF".into(),
            with_parms(tiff, predictor(kind, 2)),
        ));
    }
    images
}

/// Un color transparente y los valores invertidos.
fn altered(kind: &Kind, data: &[u8]) -> Vec<(String, Stream)> {
    let (Some(_), max) = (&kind.space, (1_i64 << kind.bits) - 1) else {
        return Vec::new();
    };
    let mut masked = kind.image(&["FlateDecode"], deflate(data));
    let mask: Vec<Object> = vec![max.into(); 2 * kind.components];
    masked.dict.set("Mask", mask);
    let mut inverted = kind.image(&["FlateDecode"], deflate(data));
    let last = if kind.name == "indexada" { max } else { 1 };
    let range = [last, 0].repeat(kind.components);
    let range: Vec<Object> = range.into_iter().map(Object::from).collect();
    inverted.dict.set("Decode", range);
    vec![
        ("transparente".into(), masked),
        ("invertida".into(), inverted),
    ]
}

/// Lo más importante: ninguna imagen completa se rechaza, tampoco si termina en
/// un solo color, que es lo que parece una imagen cortada.
#[test]
fn complete_images_are_never_rejected() {
    let mut pdf = Pdf::new();
    // Con el índice de otra página que tiene que verse igual.
    let mut cases = Vec::new();
    let mut all = kinds(&mut pdf);
    all.extend(other_kinds(&mut pdf));
    for kind in all {
        let noise = noise(kind.row() * HEIGHT);
        let ending = |value: u8| {
            let mut data = noise.clone();
            data[noise.len() / 4..].fill(value);
            data
        };
        for (content, data) in [
            ("ruido", noise.clone()),
            ("final a 0", ending(0)),
            ("final a 1", ending(255)),
            ("todo a 0", vec![0; noise.len()]),
            ("todo a 1", vec![255; noise.len()]),
        ] {
            let first = cases.len();
            let mut add = |name: String, image, same| {
                pdf.push(page(image));
                let name = format!("{} de {} bits, {content}, {name}", kind.name, kind.bits);
                cases.push((name, same));
            };
            for (name, image) in encodings(&kind, &data, <[u8]>::to_vec) {
                add(name, image, Some(first));
            }
            for (name, image) in altered(&kind, &data) {
                add(name, image, None);
            }
            // PDFium no deshace bien este predictor con 2 o 4 bits.
            let tiff = kind.image(&["FlateDecode"], deflate(&data));
            add("TIFF".into(), with_parms(tiff, predictor(&kind, 2)), None);
        }
    }
    let source = open_at(pdf, 72);
    for (index, (name, same)) in cases.iter().enumerate() {
        let page = source
            .load(index)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        if let Some(same) = same {
            assert_eq!(page.image, source.load(*same).unwrap().image, "{name}");
        }
    }
}

#[test]
fn images_with_missing_data_are_damaged() {
    let mut pdf = Pdf::new();
    let mut cases = Vec::new();
    for kind in kinds(&mut pdf) {
        let data = noise(kind.row() * HEIGHT);
        // Con la mitad de los datos, una de 8 bits podría ser una de 4.
        for percent in [0, 5, 33, 50, 52, 90, 95] {
            let cut = |data: &[u8]| data[..data.len() * percent / 100].to_vec();
            let mut images = encodings(&kind, &data, cut);
            images.extend(altered(&kind, &cut(&data)));
            // Los de antes son flujos correctos con menos datos.
            let deflated = deflate(&data);
            let deflated = kind.image(&["FlateDecode"], cut(&deflated[..deflated.len() - 4]));
            images.push(("Flate cortado".into(), deflated));
            for (name, image) in images {
                pdf.push(page(image));
                // Lo que no se puede distinguir de una imagen completa.
                let is_missed = match name.as_str() {
                    // Hay bytes para las filas, contando los del tipo.
                    "predictor PNG" => {
                        let bytes = (kind.row() + 1) * HEIGHT * percent / 100;
                        bytes > kind.row() * (HEIGHT - 1)
                    }
                    _ => false,
                };
                let bits = kind.bits;
                let name = format!("{} de {bits} bits al {percent} %, {name}", kind.name);
                cases.push((name, is_missed));
            }
        }
    }
    let source = open_at(pdf, 72);
    let wrong: Vec<_> = cases
        .iter()
        .enumerate()
        .filter(|&(index, &(_, is_missed))| {
            source.load(index).err() != (!is_missed).then_some(DAMAGED)
        })
        .map(|(_, (name, _))| name)
        .collect();
    assert!(
        wrong.is_empty(),
        "{} de {}: {wrong:#?}",
        wrong.len(),
        cases.len()
    );
}

/// Un flujo dañado por dentro o sin su suma final.
#[test]
fn damaged_streams_are_judged_by_the_pixels_they_have() {
    let data: Vec<u8> = noise(WIDTH * HEIGHT)
        .iter()
        .map(|value| value & 0x3F)
        .collect();
    let deflated = deflate(&data);
    let end = deflated.len();
    let altered = |from: usize, bytes: &[u8]| {
        let mut file = deflated.clone();
        file[from..from + bytes.len()].copy_from_slice(bytes);
        file
    };
    let file = |data| {
        let mut image = image(WIDTH, HEIGHT, "DeviceGray", 8, data);
        image.dict.set("Filter", "FlateDecode");
        page(image)
    };
    let source = open(Pdf::of([
        file(altered(end - 1, &[!deflated[end - 1]])),
        file(deflated[..end - 4].to_vec()),
        file(altered(end / 4, &[0xFF; 40])),
        file(altered(0, &[0, 0])),
    ]));
    for index in [0, 1] {
        assert_eq!(pixels(&source.load(index).unwrap()).3, data, "{index}");
    }
    for index in [2, 3] {
        assert_eq!(source.load(index), Err(DAMAGED), "{index}");
    }
}

/// Si falta menos de una fila, el flujo tiene que terminar bien: si no, lo que
/// hay puede estar mal desde el punto dañado.
#[test]
fn a_flate_stream_with_a_short_last_row_has_to_end_well() {
    // Alfabeto pequeño: el daño cambia los valores y casi no el número de bytes.
    let data: Vec<u8> = noise(WIDTH * HEIGHT)
        .iter()
        .map(|value| value & 0x3F)
        .collect();
    let deflated = deflate(&data);
    let end = deflated.len();
    let mut damaged = deflated.clone();
    damaged[end / 2..end / 2 + 40].fill(0xFF);
    let mut wrong_sum = deflated.clone();
    wrong_sum[end - 1] ^= 1;
    let short = deflate(&data[..data.len() - 9]);
    let mut short_with_wrong_sum = short.clone();
    *short_with_wrong_sum.last_mut().unwrap() ^= 1;
    let cut = deflated[..end - 12].to_vec();
    let missing = |stream: &[u8]| {
        let (available, has_ended) = filters::inflate(stream, usize::MAX, |_| {});
        (data.len() - available, has_ended)
    };
    // Los casos son lo que dicen ser: falta algo, pero no una fila.
    for stream in [&damaged, &cut, &short_with_wrong_sum] {
        let (missing, has_ended) = missing(stream);
        assert!((1..WIDTH).contains(&missing) && !has_ended, "{missing}");
    }
    assert_eq!(missing(&short), (9, true));
    assert_eq!(missing(&wrong_sum), (0, false));

    let cases = [
        ("dañado en medio", damaged, Some(DAMAGED)),
        ("cortado al final", cut, Some(DAMAGED)),
        ("corto y suma mala", short_with_wrong_sum, Some(DAMAGED)),
        ("corto y bien terminado", short, None),
        ("completo y suma mala", wrong_sum, None),
    ];
    // Lo mismo si Flate no es el último filtro.
    let file = |filters: Vec<Object>, stream: Vec<u8>| {
        let mut image = image(WIDTH, HEIGHT, "DeviceGray", 8, stream);
        image.dict.set("Filter", filters);
        page(image)
    };
    let mut pdf = Pdf::new();
    for (_, stream, _) in &cases {
        pdf.push(file(vec!["FlateDecode".into()], stream.clone()));
        pdf.push(file(vec!["A85".into(), "Fl".into()], ascii85(stream)));
    }
    let text = ascii85(&data[..data.len() - 9]);
    let nested = deflate(&text);
    let mut nested_with_wrong_sum = nested.clone();
    *nested_with_wrong_sum.last_mut().unwrap() ^= 1;
    for stream in [nested, nested_with_wrong_sum] {
        pdf.push(file(vec!["Fl".into(), "A85".into()], stream));
    }
    let source = open_at(pdf, 72);
    for (index, (name, _, failure)) in cases.iter().enumerate() {
        for index in [2 * index, 2 * index + 1] {
            assert_eq!(source.load(index).err(), *failure, "{name} {index}");
        }
    }
    let nested = 2 * cases.len();
    assert_eq!(source.load(nested).err(), None);
    assert_eq!(source.load(nested + 1).err(), Some(DAMAGED));
}

/// Si no caben para compararlas, solo se rechazan las que seguro que no llegan.
#[test]
fn oversized_images_are_judged_by_their_size() {
    let limits = Limits {
        image: WIDTH * HEIGHT,
        ..LIMITS
    };
    for (bytes, is_damaged) in [
        (WIDTH * HEIGHT, false),
        // Podría tener 4 bits, o 2, y que falte menos de una fila.
        (WIDTH * HEIGHT / 2, false),
        (WIDTH.div_ceil(4) * (HEIGHT - 1) + 1, false),
        (WIDTH.div_ceil(4) * (HEIGHT - 1), true),
    ] {
        let page = page(image(WIDTH, HEIGHT, "DeviceGray", 8, noise(bytes)));
        let source = open_reader(io::Cursor::new(Pdf::of([page]).bytes()), 72, limits).unwrap();
        let failure = source.load(&source.pages()[0]).err();
        let damaged = IngestError::Page {
            index: 0,
            failure: DAMAGED,
        };
        assert_eq!(failure, is_damaged.then_some(damaged), "{bytes}");
    }
}

/// Si falta menos de una fila se acepta, y si falta una entera, no.
#[test]
fn less_than_a_missing_row_is_accepted() {
    let mut pdf = Pdf::new();
    let mut cases = Vec::new();
    for kind in kinds(&mut pdf) {
        let data = noise(kind.row() * HEIGHT);
        for (extra, is_accepted) in [(1, true), (0, false)] {
            let cut = |data: &[u8]| data[..data.len() / HEIGHT * (HEIGHT - 1) + extra].to_vec();
            for (name, image) in encodings(&kind, &data, cut) {
                // PDFium no decodifica nada si a `RunLength` le falta un byte.
                let is_accepted =
                    is_accepted && !name.contains("RL") && !name.contains("RunLength");
                // Con los bytes de tipo de más, no se sabe que falta la fila.
                if name == "predictor PNG" && extra == 0 {
                    continue;
                }
                pdf.push(page(image));
                let bits = kind.bits;
                cases.push((
                    format!("{} de {bits} bits, {name}, {extra}", kind.name),
                    is_accepted,
                ));
            }
        }
    }
    let source = open_at(pdf, 72);
    let wrong: Vec<_> = cases
        .iter()
        .enumerate()
        .filter(|&(index, &(_, is_accepted))| {
            source.load(index).err() != (!is_accepted).then_some(DAMAGED)
        })
        .map(|(_, (name, _))| name)
        .collect();
    assert!(
        wrong.is_empty(),
        "{} de {}: {wrong:#?}",
        wrong.len(),
        cases.len()
    );
}

/// PDFium suma con acarreo las componentes de 16 bits. Hace falta una imagen con
/// valores repetidos para notar que se han sumado de otro modo.
#[test]
fn a_complete_image_of_16_bits_with_a_tiff_predictor_is_accepted() {
    let (width, height) = (400, 300);
    let mut random = Random(9);
    // Cualquier valor: con pocos niveles bastaría el byte bajo para saber cuál.
    let values: Vec<u16> = (0..width * height)
        .map(|at| match at / width {
            0..200 => random.below(1 << 16) as u16,
            _ => 0xFFFF,
        })
        .collect();
    let bytes = |values: &[u16]| {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    };
    let differences: Vec<u16> = values
        .iter()
        .enumerate()
        .map(|(at, value)| match at % width {
            0 => *value,
            _ => value.wrapping_sub(values[at - 1]),
        })
        .collect();
    let mut pdf = Pdf::new();
    let profile = dictionary! { "N" => 1 };
    let profile = pdf.add(Stream::new(profile, gray_profile(srgb_curve())));
    let image = |data: Vec<u8>| {
        let space = vec!["ICCBased".into(), profile.into()];
        let mut image = image(width, height, space, 16, deflate(&data));
        image.dict.set("Filter", "FlateDecode");
        image
    };
    let plain = image(bytes(&values));
    let mut predicted = image(bytes(&differences));
    predicted.dict.set(
        "DecodeParms",
        dictionary! {
            "Predictor" => 2, "Columns" => width as i64, "Colors" => 1, "BitsPerComponent" => 16,
        },
    );
    for image in [plain, predicted] {
        pdf.push(Page::covered(400.0, 300.0, image));
    }
    let source = open_at(pdf, 72);
    let expected = source.load(0).unwrap();
    assert_eq!(source.load(1).unwrap().image, expected.image);
}
