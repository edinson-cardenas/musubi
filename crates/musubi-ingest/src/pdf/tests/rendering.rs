//! Páginas renderizadas: tamaño, resolución, anotaciones y límites.

use std::num::NonZeroU32;

use lopdf::{Dictionary, Object};
use musubi_domain::ResolutionOrigin;

use super::extraction::jpeg2000;
use super::*;
use crate::page::{LIMITS, Limits};
use crate::pdf::PdfSource;
use crate::pdf::page::visible_area;
use crate::testing::{Jpeg, SRGB_COLORANTS, gray_profile, rgb_profile, srgb_curve};

/// Abre el documento con otro límite de imagen.
fn open_limited(pdf: Pdf, dpi: u32, image: usize) -> PdfSource {
    open_reader(
        std::io::Cursor::new(pdf.bytes()),
        dpi,
        Limits { image, ..LIMITS },
    )
    .unwrap()
}

#[test]
fn a_page_is_rendered_at_300_dpi_with_its_physical_size() {
    // Medio cuadro rojo: la mitad inferior de la página, sin girar.
    let page = |rotation| {
        Page::new(595.28, 841.89, "1 0 0 rg 0 0 595.28 420.945 re f").with("Rotate", rotation)
    };
    let source = open(Pdf::of([page(0), page(90)]));
    let page = source.load(0).unwrap();
    let (width, height, format, data) = pixels(&page);
    assert_eq!((width, height, format), (2480, 3508, PixelFormat::Rgb8));
    assert_eq!(physical(&page), [595.28, 841.89]);
    assert_eq!(page.resolution, ResolutionOrigin::Declared);
    assert_eq!(
        page.pdf,
        Some(PdfPageInfo {
            extraction: RENDERED,
            reduced_dpi: None,
            annotations: false
        })
    );
    let at = |x: usize, y: usize| &data[(y * 2480 + x) * 3..][..3];
    for x in [0, 1240, 2479] {
        assert_eq!(at(x, 0), [255; 3]);
        assert_eq!(at(x, 1752), [255; 3]);
        assert_eq!(at(x, 1756), [255, 0, 0]);
        assert_eq!(at(x, 3507), [255, 0, 0]);
    }

    // El giro es horario: lo de abajo queda a la izquierda.
    let page = source.load(1).unwrap();
    let (width, height, _, data) = pixels(&page);
    assert_eq!((width, height), (3508, 2480));
    assert_eq!(physical(&page), [841.89, 595.28]);
    assert_eq!(data[..3], [255, 0, 0]);
    assert_eq!(data[3507 * 3..][..3], [255; 3]);
}

#[test]
fn a_rendered_crop_keeps_only_the_visible_area() {
    let page = Page::new(100.0, 100.0, "0 0 1 rg 50 50 50 50 re f")
        .with("CropBox", numbers(&[40.0, 40.0, 200.0, 60.0]));
    let page = open_at(Pdf::of([page]), 72).load(0).unwrap();
    // La caja se limita a la página: de 40 a 100 y de 40 a 60.
    let (width, height, _, data) = pixels(&page);
    assert_eq!((width, height), (60, 20));
    assert_eq!(physical(&page), [60.0, 20.0]);
    for (index, pixel) in data.chunks(3).enumerate() {
        let is_blue = index % 60 >= 10 && index / 60 < 10;
        assert_eq!(pixel, if is_blue { [0, 0, 255] } else { [255; 3] });
    }
}

/// Sin color queda en gris, y el texto no tiene los bordes de colores del
/// suavizado para pantallas LCD.
#[test]
fn text_is_smoothed_in_gray() {
    // PDFium dibuja como trazado el texto grande, que nunca tendría esos bordes.
    let page = Page::new(100.0, 30.0, "BT /F 12 Tf 5 8 Td (Musubi) Tj ET");
    let page = open_at(Pdf::of([page]), 72).load(0).unwrap();
    let (_, _, format, data) = pixels(&page);
    assert_eq!(format, PixelFormat::Gray8);
    assert!(data.iter().any(|&value| value < 128));
    assert!(data.iter().any(|value| (128..255).contains(value)));
}

/// Una página de 1×1 pulgadas ocupa `3 · dpi²` bytes en color.
#[test]
fn a_page_over_the_limit_uses_the_highest_resolution_that_fits() {
    let bytes = |dpi: usize| 3 * dpi * dpi;
    let vector = || Pdf::of([Page::new(72.0, 72.0, "0 0 9 9 re f")]);
    let too_large = Err(IngestError::Page {
        index: 0,
        failure: PageFailure::TooLarge,
    });
    // Resolución pedida, límite de imagen y resolución final.
    for (dpi, limit, expected) in [
        (300, bytes(300), Some((300, None))),
        (300, bytes(300) - 1, Some((299, NonZeroU32::new(299)))),
        (300, bytes(200) + 5, Some((200, NonZeroU32::new(200)))),
        (300, bytes(150), Some((150, NonZeroU32::new(150)))),
        (300, bytes(150) - 1, None),
        // Una resolución pedida menor que 150 no se reduce.
        (100, bytes(100), Some((100, None))),
        (100, bytes(100) - 1, None),
        (u32::MAX, bytes(151), Some((151, NonZeroU32::new(151)))),
    ] {
        let source = open_limited(vector(), dpi, limit);
        let page = source.load(&source.pages()[0]);
        let Some((side, reduced_dpi)) = expected else {
            assert_eq!(page, too_large, "{dpi} {limit}");
            continue;
        };
        let page = page.unwrap();
        assert_eq!(pixels(&page).0, side, "{dpi} {limit}");
        assert_eq!(pixels(&page).1, side, "{dpi} {limit}");
        assert_eq!(page.pdf.unwrap().reduced_dpi, reduced_dpi, "{dpi} {limit}");
        // El tamaño físico no depende de la resolución.
        assert_eq!(physical(&page), [72.0, 72.0]);
    }
}

#[test]
fn a_native_image_over_the_limit_is_rendered() {
    let pdf = |width: usize, height: usize| {
        let image = image(width, height, "DeviceGray", 8, noise(width * height));
        Pdf::of([Page::covered(10.0, 10.0, image)])
    };
    // A 300 DPI, 42×42 píxeles en color: 5292 bytes.
    for (side, extraction) in [(46, NATIVE), (47, RENDERED), (80, RENDERED)] {
        let source = open_limited(pdf(side, side), 300, 80 * 80);
        let page = source.load(&source.pages()[0]).unwrap();
        let info = page.pdf.unwrap();
        // PDFium la podría entregar en color, y entonces no cabría para
        // compararla, pero los píxeles son los mismos.
        assert_eq!(
            (info.extraction, info.reduced_dpi),
            (extraction, None),
            "{side}"
        );
        assert_eq!(pixels(&page).3, noise(side * side), "{side}");
    }
    // PDFium la decodificaría entera: por encima del doble, no se lee.
    let source = open_limited(pdf(114, 114), 300, 80 * 80);
    assert_eq!(
        source.load(&source.pages()[0]),
        Err(IngestError::Page {
            index: 0,
            failure: PageFailure::TooLarge
        })
    );
}

/// La página más alta que admite un PDF tendría 66 000 píxeles: con 65 536 caben 327 DPI.
#[test]
fn a_page_longer_than_the_side_limit_is_reduced() {
    let page = Page::new(10.0, 14_400.0, "0 0 9 9 re f");
    let source = open_reader(std::io::Cursor::new(Pdf::of([page]).bytes()), 330, LIMITS).unwrap();
    let page = source.load(&source.pages()[0]).unwrap();
    let info = page.pdf.unwrap();
    assert_eq!(info.reduced_dpi.map(|dpi| dpi.get()), Some(327));
    assert_eq!(pixels(&page).1, 65_400);

    // Una sola imagen a 350 DPI, y otra que ya no se lee.
    let strip = |height: usize| {
        let image = image(8, height, "DeviceGray", 8, noise(8 * height));
        let source = open(Pdf::of([Page::covered(10.0, 14_400.0, image)]));
        source.load(0)
    };
    let page = strip(70_000).unwrap();
    let info = page.pdf.unwrap();
    assert_eq!(info.extraction, RENDERED);
    assert_eq!(info.reduced_dpi.map(|dpi| dpi.get()), Some(327));
    assert_eq!(pixels(&page).1, 65_400);
    assert_eq!(strip(131_073).err(), Some(PageFailure::TooLarge));
}

/// Con los límites reales. La primera es la mayor página cuadrada que cabe.
#[test]
fn absurd_pages_are_rejected_without_affecting_the_others() {
    let vector = "0 0 9 9 re f";
    let bomb = || image(60_000, 60_000, "DeviceGray", 8, vec![0; 30]);
    let mut pdf = Pdf::new();
    let bomb_id = pdf.add(bomb());
    let form = pdf.add(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => numbers(&[0.0, 0.0, 72.0, 72.0]),
            "Resources" => dictionary! { "XObject" => dictionary! { "I" => bomb_id } },
        },
        covering(72.0, 72.0).into_bytes(),
    ));
    for page in [
        Page::new(3_200.0, 3_200.0, vector),
        Page::new(3_300.0, 3_300.0, vector),
        Page::new(1e30, 1e30, vector),
        Page::new(1e30, 72.0, vector),
        Page::new(0.05, 72.0, vector),
        Page::covered(1e30, 1e30, image(2, 2, "DeviceGray", 8, vec![0; 4])),
        Page::covered(72.0, 72.0, bomb()),
        Page::new(72.0, 72.0, "/N Do").with_resource("XObject", dictionary! { "N" => form }),
        Page::covered(
            72.0,
            72.0,
            image(2_000_000, 2_000_000, "DeviceGray", 8, vec![0]),
        ),
        Page::new(72.0, 72.0, vector),
    ] {
        pdf.push(page);
    }
    let source = open(pdf);
    let reduced = source.info(0).reduced_dpi.unwrap().get();
    assert_eq!(reduced, 150);
    for (index, failure) in [
        (1, PageFailure::TooLarge),
        (2, PageFailure::TooLarge),
        (3, PageFailure::TooLarge),
        (4, DAMAGED),
        (5, PageFailure::TooLarge),
        (6, PageFailure::TooLarge),
        (7, PageFailure::TooLarge),
        (8, PageFailure::TooLarge),
    ] {
        assert_eq!(source.load(index).err(), Some(failure), "{index}");
    }
    assert!(source.load(9).is_ok());
}

/// PDFium no aplica `UserUnit` ni permite leerla: el tamaño físico es el de las
/// cajas sin escalar. Si una versión nueva la aplicara, esta prueba lo dirá.
#[test]
fn user_unit_is_not_applied() {
    let page = Page::new(72.0, 36.0, "0 0 9 9 re f").with("UserUnit", 2.0);
    let page = open(Pdf::of([page])).load(0).unwrap();
    assert_eq!(physical(&page), [72.0, 36.0]);
}

/// Anotación con un cuadro negro como aspecto.
fn annotation(pdf: &mut Pdf, kind: &str, flags: i64) -> Dictionary {
    let appearance = pdf.add(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => numbers(&[0.0, 0.0, 20.0, 20.0]),
        },
        b"0 0 20 20 re f".to_vec(),
    ));
    dictionary! {
        "Type" => "Annot",
        "Subtype" => kind,
        "Rect" => numbers(&[0.0, 0.0, 20.0, 20.0]),
        "F" => flags,
        "AP" => dictionary! { "N" => appearance },
    }
}

#[test]
fn annotations_are_reported_and_never_drawn() {
    let mut pdf = Pdf::new();
    let mut expected = Vec::new();
    for (kind, flags, is_reported) in [
        ("Text", 0, true),
        ("FreeText", 0, true),
        ("Line", 0, true),
        ("Square", 0, true),
        ("Highlight", 0, true),
        ("Underline", 0, true),
        ("StrikeOut", 0, true),
        ("Stamp", 4, true),
        ("Ink", 0, true),
        ("FileAttachment", 0, true),
        ("Watermark", 0, true),
        ("Widget", 0, true),
        ("Link", 0, false),
        ("Popup", 0, false),
        ("Stamp", 1 << 1, false),
        ("Stamp", 1 << 5, false),
    ] {
        let annotation = annotation(&mut pdf, kind, flags);
        // Una con la imagen sola y otra renderizada.
        let image = image(20, 20, "DeviceGray", 8, vec![200; 400]);
        pdf.push(Page::covered(20.0, 20.0, image).annotated(annotation.clone()));
        pdf.push(Page::new(20.0, 20.0, "0.5 g 0 0 1 1 re f").annotated(annotation));
        expected.push((kind, flags, is_reported));
    }
    let field = pdf.add(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx",
        "T" => Object::string_literal("campo"), "V" => Object::string_literal("valor"),
        "DA" => Object::string_literal("/F 12 Tf 0 g"),
        "Rect" => numbers(&[0.0, 0.0, 20.0, 20.0]),
        "MK" => dictionary! { "BG" => vec![Object::Integer(0)] },
    });
    pdf.catalog.set(
        "AcroForm",
        dictionary! { "Fields" => vec![field.into()], "NeedAppearances" => true },
    );
    pdf.push(Page::new(20.0, 20.0, "").annotated(field));

    let source = open_at(pdf, 72);
    for (index, (kind, flags, is_reported)) in expected.iter().enumerate() {
        let native = source.load(2 * index).unwrap();
        let info = native.pdf.unwrap();
        assert_eq!(info.extraction, NATIVE, "{kind} {flags}");
        assert_eq!(info.annotations, *is_reported, "{kind} {flags}");
        assert!(pixels(&native).3.iter().all(|&value| value == 200));

        let rendered = source.load(2 * index + 1).unwrap();
        assert_eq!(rendered.pdf.unwrap().annotations, *is_reported);
        let drawn = pixels(&rendered).3.iter().filter(|&&value| value < 255);
        assert_eq!(drawn.count(), 1, "{kind} {flags}");
    }
    let form = source.load(2 * expected.len()).unwrap();
    assert!(form.pdf.unwrap().annotations);
    assert!(pixels(&form).3.iter().all(|&value| value == 255));
}

/// Una imagen única que no cabe se ve a la mayor resolución que cabe, aunque
/// pase de la pedida. Como un A4 en color a 800 DPI, con todo dividido por 10.
#[test]
fn an_oversized_image_keeps_the_highest_resolution_that_fits() {
    let (width, height) = (59.528, 84.189);
    let (columns, rows) = (661, 935);
    let native = columns * rows * 3;
    let page = |rotation| {
        // Mitad izquierda roja y mitad derecha azul.
        let data = (0..rows * columns)
            .flat_map(|index| {
                if index % columns < columns / 2 {
                    [255, 0, 0]
                } else {
                    [0, 0, 255]
                }
            })
            .collect();
        Page::covered(width, height, image(columns, rows, "DeviceRGB", 8, data))
            .with("Rotate", rotation)
    };
    // Las mismas proporciones que 128 MiB y un A4 de 6614×9354 píxeles.
    let limit = native * 128 * 1024 * 1024 / (6614 * 9354 * 3);
    for (rotation, dpi) in [(0, 300), (90, 300), (0, 72), (0, 700)] {
        let source = open_limited(Pdf::of([page(rotation)]), dpi, limit);
        let page = source.load(&source.pages()[0]).unwrap();
        let info = page.pdf.unwrap();
        assert_eq!(info.extraction, RENDERED);
        let reduced = info.reduced_dpi.unwrap().get();
        assert!((675..=685).contains(&reduced), "{reduced}");
        let (columns, rows, format, data) = pixels(&page);
        assert_eq!(format, PixelFormat::Rgb8);
        // Un DPI más no cabría.
        assert!(data.len() <= limit && data.len() > limit * 99 / 100);
        let corners = [0, data.len() - 3].map(|at| data[at..at + 3].to_vec());
        assert_eq!(corners, [[255, 0, 0], [0, 0, 255]]);
        assert_eq!(columns > rows, rotation == 90);
    }
    // Tiene 799,6 DPI. Por un byte no cabe, y también se avisa.
    let source = open_limited(Pdf::of([page(0)]), 300, native - 1);
    let info = source.load(&source.pages()[0]).unwrap().pdf.unwrap();
    assert_eq!(info.reduced_dpi, NonZeroU32::new(799));
    // Con margen, también la mayor que quepa: 598×747 píxeles en color.
    let margin = Page::new(80.0, 100.0, covering(width, height));
    let margin = margin.with_image(page(0).image.unwrap());
    let source = open_limited(Pdf::of([margin]), 300, limit);
    let info = source.load(&source.pages()[0]).unwrap().pdf.unwrap();
    assert_eq!(
        (info.extraction, info.reduced_dpi),
        (RENDERED, NonZeroU32::new(538))
    );
    // Por debajo de 150 DPI es demasiado grande, como cualquier página: 100×100
    // píxeles a 72 DPI caben a la mitad de resolución.
    let large = Page::covered(
        100.0,
        100.0,
        image(100, 100, "DeviceRGB", 8, vec![9; 30_000]),
    );
    let source = open_limited(Pdf::of([large]), 300, 15_000);
    assert_eq!(
        source.load(&source.pages()[0]),
        Err(IngestError::Page {
            index: 0,
            failure: PageFailure::TooLarge
        })
    );
}

/// El límite de una imagen incrustada cuenta todas sus componentes.
#[test]
fn every_component_counts_for_the_embedded_limit() {
    // PDFium no llega a decodificar la de tres componentes, que es falsa.
    let mut jpx = jpeg2000();
    let components = 40;
    assert_eq!(jpx[components..components + 2], [0, 1]);
    let embedded = |file: Vec<u8>| {
        let mut image = image(12, 8, "DeviceRGB", 8, file);
        image.dict.set("Filter", "JPXDecode");
        image
    };
    let gray = embedded(jpx.clone());
    jpx[components + 1] = 3;
    for (image, bytes) in [
        (gray, 96),
        (embedded(jpx), 288),
        (image(12, 8, "DeviceRGB", 8, vec![9; 288]), 288),
        (image(12, 8, "DeviceGray", 8, vec![9; 96]), 96),
    ] {
        for (limit, is_too_large) in [(bytes / 2 - 1, true), (bytes / 2, false)] {
            let page = Page::covered(1.0, 1.0, image.clone());
            let source = open_limited(Pdf::of([page]), 72, limit);
            let failure = source.load(&source.pages()[0]).err();
            let too_large = IngestError::Page {
                index: 0,
                failure: PageFailure::TooLarge,
            };
            assert_eq!(failure == Some(too_large), is_too_large, "{bytes} {limit}");
        }
    }
}

/// Medidas escritas a mano: un recorte de 60×20 puntos en una página girada.
#[test]
fn a_rotated_crop_has_the_size_that_is_seen() {
    let crop = |rotation| {
        Page::new(100.0, 200.0, "0 0 1 rg 10 20 30 20 re f")
            .with("CropBox", numbers(&[10.0, 20.0, 70.0, 40.0]))
            .with("Rotate", rotation)
    };
    let source = open_at(Pdf::of([crop(90), crop(270)]), 72);
    // La mitad izquierda, que es azul, pasa arriba con 90° y abajo con 270°.
    for (index, blue_rows) in [(0, 0..30), (1, 30..60)] {
        let page = source.load(index).unwrap();
        assert_eq!(physical(&page), [20.0, 60.0]);
        let (width, height, _, data) = pixels(&page);
        assert_eq!((width, height), (20, 60));
        for (at, pixel) in data.chunks(3).enumerate() {
            let is_blue = blue_rows.contains(&(at / 20));
            assert_eq!(pixel, if is_blue { [0, 0, 255] } else { [255; 3] });
        }
    }
}

/// Una plantilla se pinta con el color de la página, aunque sea de un canal.
#[test]
fn an_oversized_image_keeps_its_color() {
    let mut stencil = image(48, 48, "DeviceGray", 1, vec![0; 288]);
    stencil.dict.remove(b"ColorSpace");
    stencil.dict.set("ImageMask", true);
    let palette = Object::String(
        [[255, 0, 0]; 256].concat(),
        lopdf::StringFormat::Hexadecimal,
    );
    let space = vec!["Indexed".into(), "DeviceRGB".into(), 255.into(), palette];
    let indexed = image(48, 48, space, 8, vec![9; 48 * 48]);
    for image in [stencil, indexed] {
        let page = Page::covered(12.0, 12.0, image).before("1 0 0 rg");
        let source = open_limited(Pdf::of([page]), 72, 48 * 48);
        let page = source.load(&source.pages()[0]).unwrap();
        let (width, _, format, data) = pixels(&page);
        // 27 píxeles son 162 DPI, los que caben en color de los 288 que tiene.
        assert_eq!((width, format), (27, PixelFormat::Rgb8));
        assert_eq!(page.pdf.unwrap().reduced_dpi, NonZeroU32::new(164));
        assert_eq!(data[data.len() / 2 / 3 * 3..][..3], [255, 0, 0]);
    }
}

/// Lo mismo con un perfil: si es de tres componentes, tiene color.
#[test]
fn an_oversized_image_with_a_profile_keeps_its_color() {
    for (components, profile, expected) in [
        (
            3,
            rgb_profile(SRGB_COLORANTS, &srgb_curve()),
            (33, PixelFormat::Rgb8),
        ),
        // En gris cabe a su resolución.
        (1, gray_profile(srgb_curve()), (48, PixelFormat::Gray8)),
    ] {
        let mut pdf = Pdf::new();
        let profile = pdf.add(Stream::new(dictionary! { "N" => components }, profile));
        let space = vec!["ICCBased".into(), profile.into()];
        let color = [200, 40, 90][..components as usize].repeat(48 * 48);
        pdf.push(Page::covered(12.0, 12.0, image(48, 48, space, 8, color)));
        // La mitad de lo que ocupa en color: el mínimo para poder leerla.
        let source = open_limited(pdf, 72, 48 * 48 * 3 / 2);
        let page = source.load(&source.pages()[0]).unwrap();
        let (width, _, format, data) = pixels(&page);
        assert_eq!((width, format), expected);
        assert!(data[0].abs_diff(200) <= 2, "{}", data[0]);
    }
}

/// Un JPEG CMYK ocupa cuatro bytes por píxel, no tres.
#[test]
fn an_embedded_cmyk_jpeg_counts_its_four_components() {
    let file = Jpeg::flat(40, 60, 4, |_, _, _| 90).sequential();
    // Se admite el doble del límite de una página: 40 × 60 × 4 / 2.
    for (limit, is_ok) in [(4_800, true), (4_799, false)] {
        let image = jpeg_image(40, 60, "DeviceCMYK", file.clone());
        let source = open_limited(Pdf::of([Page::covered(10.0, 15.0, image)]), 72, limit);
        let failure = source.load(&source.pages()[0]).err();
        let too_large = IngestError::Page {
            index: 0,
            failure: PageFailure::TooLarge,
        };
        assert_eq!(failure, (!is_ok).then_some(too_large), "{limit}");
    }
}

/// Imagen de 1 bit que pinta con el color de la página donde vale 0.
fn stencil(width: usize, height: usize) -> Stream {
    let mut stencil = image(
        width,
        height,
        "DeviceGray",
        1,
        noise(width.div_ceil(8) * height),
    );
    stencil.dict.remove(b"ColorSpace");
    stencil.dict.set("ImageMask", true);
    stencil
}

/// Una imagen única que no se puede extraer conserva su resolución si pasa de
/// la pedida.
#[test]
fn a_sharper_image_that_is_not_extracted_keeps_its_resolution() {
    let gray = |width, height| image(width, height, "DeviceGray", 8, noise(width * height));
    let mut pdf = Pdf::new();
    let mut cases = Vec::new();
    // 20×30 puntos: 100×150 píxeles son 360 DPI y 80×120, 288. A 300 DPI son
    // 83×125.
    for (width, height, expected) in [(100, 150, (100, 150)), (80, 120, (83, 125))] {
        let mask = pdf.add(image(
            width,
            height,
            "DeviceGray",
            8,
            vec![128; width * height],
        ));
        let mut masked = gray(width, height);
        masked.dict.set("SMask", mask);
        let page = |image| Page::covered(20.0, 30.0, image);
        for (name, page, expected) in [
            ("plantilla", page(stencil(width, height)), expected),
            ("máscara", page(masked), expected),
            (
                "recorte",
                page(gray(width, height)).before("2 2 9 9 re W n"),
                expected,
            ),
            (
                "transparencia",
                page(gray(width, height))
                    .with_resource(
                        "ExtGState",
                        dictionary! { "G" => dictionary! { "ca" => 0.5 } },
                    )
                    .before("/G gs"),
                expected,
            ),
            // Con algo más en la página, vale la resolución pedida.
            (
                "plantilla y vector",
                page(stencil(width, height)).after("1 1 5 5 re f"),
                (83, 125),
            ),
            (
                "dos plantillas",
                page(stencil(width, height)).after("q 5 0 0 5 1 1 cm /I Do Q"),
                (83, 125),
            ),
        ] {
            pdf.push(page);
            cases.push((name, width, expected));
        }
    }
    pdf.push(Page::covered(20.0, 30.0, stencil(100, 150)).before("1 0 0 rg"));
    let source = open(pdf);
    for (index, &(name, width, expected)) in cases.iter().enumerate() {
        let page = source.load(index).unwrap();
        let info = page.pdf.unwrap();
        let found = (pixels(&page).0, pixels(&page).1);
        assert_eq!(found, expected, "{name} {width}");
        assert_eq!(
            (info.extraction, info.reduced_dpi),
            (RENDERED, None),
            "{name}"
        );
        assert_eq!(physical(&page), [20.0, 30.0], "{name}");
    }

    // Píxel a píxel, con el color de la página: 13 bytes por fila.
    let page = source.load(cases.len()).unwrap();
    let (_, _, format, data) = pixels(&page);
    assert_eq!(format, PixelFormat::Rgb8);
    let bits = noise(13 * 150);
    for (at, pixel) in data.chunks(3).enumerate() {
        let (x, y) = (at % 100, at / 100);
        let is_painted = bits[y * 13 + x / 8] >> (7 - x % 8) & 1 == 0;
        let expected = if is_painted { [255, 0, 0] } else { [255; 3] };
        assert_eq!(pixel, expected, "{x} {y}");
    }
}

/// Si no cabe a su resolución, se usa la mayor que quepa y se avisa.
#[test]
fn a_sharper_image_that_is_not_extracted_is_reduced_to_fit() {
    // Una plantilla de 1200 DPI en media pulgada, y límite para 500 en color.
    let page = Page::covered(36.0, 36.0, stencil(600, 600));
    let source = open_limited(Pdf::of([page]), 300, 250 * 250 * 3);
    let page = source.load(&source.pages()[0]).unwrap();
    assert_eq!(pixels(&page).0, 250);
    let info = page.pdf.unwrap();
    assert_eq!(info.extraction, RENDERED);
    // El redondeo a 250 píxeles admite algo más de 500 DPI.
    assert_eq!(info.reduced_dpi, NonZeroU32::new(500));
}

/// Un fax puede tener el doble de resolución en un eje: cuenta la mayor.
#[test]
fn the_resolution_of_an_image_is_the_one_of_its_sharper_axis() {
    // Una pulgada: 400 y 200 DPI.
    let sizes = [(400, 200), (200, 400)];
    let page = |(width, height)| Page::covered(72.0, 72.0, stencil(width, height));
    let source = open(Pdf::of(sizes.map(page)));
    for (index, size) in sizes.into_iter().enumerate() {
        let page = source.load(index).unwrap();
        assert_eq!((pixels(&page).0 as usize, pixels(&page).1 as usize), size);
    }
}

/// Al redondear los lados a píxeles, cada eje queda con su propia escala: en una
/// página estrecha se separan, y el contenido tiene que llenarla.
#[test]
fn each_axis_of_a_rendered_page_has_its_own_scale() {
    let sizes = [(10.4, 1_000.0), (1_000.0, 10.4)];
    let page = |(width, height)| Page::new(width, height, format!("0 0 {width} {height} re f"));
    let source = open_at(Pdf::of(sizes.map(page)), 72);
    for index in 0..sizes.len() {
        let page = source.load(index).unwrap();
        assert!(pixels(&page).3.iter().all(|&value| value == 0), "{index}");
    }
}

/// Un escaneo con margen o inclinado conserva su resolución si es lo único de
/// la página y ocupa al menos la mitad. Las páginas miden 100×150 puntos.
#[test]
fn a_loose_image_keeps_its_resolution_if_it_fills_half_the_page() {
    // Imagen negra de unas medidas en puntos, a una resolución.
    let black = |width: f64, height: f64, dpi: f64| {
        let [columns, rows] = [width, height].map(|side| (side * dpi / 72.0).round() as usize);
        image(columns, rows, "DeviceGray", 8, vec![0; columns * rows])
    };
    let page = |[x, y, width, height]: [f64; 4], dpi| {
        let content = format!("q {width} 0 0 {height} {x} {y} cm /I Do Q");
        Page::new(100.0, 150.0, content).with_image(black(width, height, dpi))
    };
    // Girada alrededor del centro.
    let tilted = |degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let matrix = [
            100.0 * cos,
            100.0 * sin,
            -150.0 * sin,
            150.0 * cos,
            50.0 - 50.0 * cos + 75.0 * sin,
            75.0 - 50.0 * sin - 75.0 * cos,
        ];
        let matrix = matrix.map(|value| format!("{value:.6}")).join(" ");
        Page::new(100.0, 150.0, format!("q {matrix} cm /I Do Q"))
            .with_image(black(100.0, 150.0, 600.0))
    };
    // Cinco milímetros por cada lado.
    let edge = 14.173;
    let margin = [edge, edge, 100.0 - 2.0 * edge, 150.0 - 2.0 * edge];
    let (native, requested) = ((833, 1250), (417, 625));
    let crop = Page::new(300.0, 300.0, "q 80 0 0 130 210 160 cm /I Do Q")
        .with("CropBox", numbers(&[200.0, 150.0, 300.0, 300.0]))
        .with_image(black(80.0, 130.0, 600.0));
    let huge = "q 1e39 0 0 1e39 -9 -9 cm /I Do Q";
    let cases = [
        ("margen", page(margin, 600.0), native),
        (
            "margen y giro",
            page(margin, 600.0).with("Rotate", 90),
            (1250, 833),
        ),
        ("margen y recorte", crop, native),
        ("inclinación leve", tilted(2.0), native),
        ("inclinada", tilted(10.0), native),
        ("menos de 300", page(margin, 200.0), requested),
        (
            "margen y vector",
            page(margin, 600.0).after("1 1 5 5 re f"),
            requested,
        ),
        ("pequeña", page([40.0, 60.0, 20.0, 20.0], 1200.0), requested),
        ("51 %", page([0.0, 0.0, 51.0, 150.0], 600.0), native),
        ("49 %", page([0.0, 0.0, 49.0, 150.0], 600.0), requested),
        // Es grande, pero se ve menos de la mitad.
        (
            "casi toda fuera",
            page([60.0, 0.0, 100.0, 150.0], 600.0),
            requested,
        ),
        (
            "matriz enorme",
            Page::new(100.0, 150.0, huge).with_image(black(9.0, 9.0, 600.0)),
            requested,
        ),
    ];
    // Un fax con margen, con el doble de resolución en un eje: 400 y 200 DPI.
    let fax = |columns: usize, rows: usize| {
        let image = image(columns, rows, "DeviceGray", 8, vec![0; columns * rows]);
        page(margin, 72.0).with_image(image)
    };
    let cases = cases.into_iter().chain([
        ("400×200", fax(398, 338), (556, 833)),
        ("200×400", fax(199, 676), (556, 833)),
    ]);
    let mut pdf = Pdf::new();
    let mut expected = Vec::new();
    for (name, page, size) in cases {
        pdf.push(page);
        expected.push((name, size));
    }
    let source = open(pdf);
    for (index, (name, size)) in expected.into_iter().enumerate() {
        let page = source.load(index).unwrap();
        let info = page.pdf.unwrap();
        assert_eq!((pixels(&page).0, pixels(&page).1), size, "{name}");
        assert_eq!(
            (info.extraction, info.reduced_dpi),
            (RENDERED, None),
            "{name}"
        );
    }

    // El margen se conserva: 118 píxeles por lado a 600 DPI.
    let page = source.load(0).unwrap();
    assert_eq!(physical(&page), [100.0, 150.0]);
    let (_, _, format, data) = pixels(&page);
    assert_eq!(format, PixelFormat::Gray8);
    for (at, &value) in data.iter().enumerate() {
        let (x, y) = (at % 833, at / 833);
        let distance = x.min(832 - x).min(y).min(1249 - y);
        // En el borde, PDFium puede ocupar un píxel de más o de menos.
        if !(116..=120).contains(&distance) {
            assert_eq!(value, if distance < 118 { 255 } else { 0 }, "{x} {y}");
        }
    }
}

/// Si no cabe a su resolución, se usa la mayor que quepa y se avisa.
#[test]
fn a_loose_image_that_does_not_fit_is_reduced_with_notice() {
    // Una pulgada a 1200 DPI, con margen: en gris cabe y en color no.
    let page = |space: &str, channels: usize| {
        let image = image(1000, 1000, space, 8, vec![90; 1_000_000 * channels]);
        Page::new(72.0, 72.0, "q 60 0 0 60 6 6 cm /I Do Q").with_image(image)
    };
    for (space, channels, side) in [("DeviceGray", 1, 1200), ("DeviceRGB", 3, 707)] {
        let source = open_limited(Pdf::of([page(space, channels)]), 300, 1_500_000);
        let page = source.load(&source.pages()[0]).unwrap();
        assert_eq!(pixels(&page).0, side, "{space}");
        let reduced = NonZeroU32::new(side).filter(|_| side < 1200);
        assert_eq!(page.pdf.unwrap().reduced_dpi, reduced, "{space}");
    }
}

#[test]
fn the_visible_area_of_an_image_is_the_one_inside_the_page() {
    let area = |corners| visible_area(corners, [10.0, 20.0]);
    let square = |from: f64, to: f64| [[from, from], [to, from], [to, to], [from, to]];
    assert_eq!(area(square(2.0, 5.0)), 9.0);
    assert_eq!(area(square(-3.0, 5.0)), 25.0);
    assert_eq!(area(square(-1e6, 1e6)), 200.0);
    assert_eq!(area(square(30.0, 50.0)), 0.0);
    // Un rombo centrado en una esquina: solo se ve un cuarto.
    assert_eq!(
        area([[4.0, 0.0], [0.0, 4.0], [-4.0, 0.0], [0.0, -4.0]]),
        8.0
    );
    // Los valores no finitos no llegan a ninguna fracción de la página.
    for value in [f64::NAN, f64::INFINITY] {
        for corners in [
            square(0.0, value),
            square(-value, value),
            square(value, value),
        ] {
            let area = area(corners);
            assert!(area.is_nan() || area == 0.0, "{corners:?} {area}");
        }
    }
}
