//! Trazos del dibujo que entran en la caja del texto (§6.4).
//!
//! Los globos y las letras son dibujos propios. En la última prueba, las cajas son
//! las que da el detector.

use musubi_domain::asset::MaskQuality::{Provisional, Usable};
use musubi_domain::stages::vision::{DetectionClass, MaskProposal};

use super::detector::{color_page, detect, gray_page};
use super::text_mask::{Canvas, Layer, assert_quality, distance, extent, measure};

const SIZE: (usize, usize) = (170, 210);
/// Centro del texto de [`text`], que ocupa de 47 a 123 y de 48 a 163.
const CENTER: (f32, f32) = (85.0, 105.0);
/// Cajas holgadas: por igual, hacia cada esquina y hacia cada lado.
const LOOSE: [[f32; 4]; 7] = [
    [33.4, 34.2, 103.0, 142.0],
    [22.0, 24.5, 116.0, 154.0],
    [33.0, 34.0, 118.0, 157.0],
    [18.0, 33.0, 117.5, 144.0],
    [32.0, 20.0, 104.0, 170.0],
    [20.3, 34.0, 131.0, 142.0],
    [32.0, 34.0, 104.0, 168.0],
];

fn text() -> Layer {
    Layer::text(SIZE, (45.0, 45.0), 36.0, 4.0)
}

/// Contorno de anchura `stroke` de la forma cuya distancia al borde, negativa por
/// dentro, da `shape`.
fn outline(size: (usize, usize), stroke: f32, shape: impl Fn(f32, f32) -> f32) -> Layer {
    Layer::new(size.0, size.1, |x, y| shape(x, y).abs() <= stroke / 2.0)
}

/// Elipse alrededor de [`CENTER`].
fn oval(width: f32, height: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let (x, y) = (x - CENTER.0, y - CENTER.1);
        let radius = (x / width).hypot(y / height);
        let slope = (x / width / width).hypot(y / height / height);
        (radius - 1.0) * radius / slope.max(1e-6)
    }
}

/// Rectángulo alrededor de [`CENTER`].
fn rectangle(width: f32, height: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| ((x - CENTER.0).abs() - width).max((y - CENTER.1).abs() - height)
}

/// Una elipse con una cola hacia abajo a la derecha.
fn oval_with_tail(x: f32, y: f32) -> f32 {
    let tail = ((x - 108.0).abs() - (222.0 - y) / 3.0).max(150.0 - y);
    oval(68.0, 86.0)(x, y).min(tail)
}

/// Solo queda el texto, y la máscara de cada caja es apta.
#[track_caller]
fn assert_removed(outline: &Layer, boxes: &[[f32; 4]]) {
    let text = text();
    for (ink, background) in [(0, 255), (255, 10)] {
        let canvas = Canvas::new(SIZE, &[background])
            .paint(outline, &[ink])
            .paint(&text, &[ink]);
        for &bbox in boxes {
            assert_quality(&canvas.found(bbox), &text, Usable, 0.98, 0.98);
        }
    }
}

/// No se pierde tinta del texto, y la máscara no permite limpiar.
#[track_caller]
fn assert_kept(drawing: &Layer, text: &Layer, bbox: [f32; 4]) {
    let found = Canvas::new((text.width, text.height), &[255])
        .paint(drawing, &[0])
        .paint(text, &[0])
        .found(bbox);
    assert_quality(&found, text, Provisional, 0.98, 0.0);
}

/// Los dos dibujos juntos.
fn joined(mut first: Layer, second: &Layer) -> Layer {
    for (level, other) in first.level.iter_mut().zip(&second.level) {
        *level = level.max(*other);
    }
    first
}

fn nothing() -> Layer {
    Layer::new(SIZE.0, SIZE.1, |_, _| false)
}

#[test]
fn the_outline_of_a_balloon_is_not_text() {
    for stroke in [2.0, 3.5, 5.0, 8.0] {
        assert_removed(&outline(SIZE, stroke, oval(66.0, 86.0)), &LOOSE);
        assert_removed(&outline(SIZE, stroke, rectangle(56.0, 76.0)), &LOOSE);
    }
    // Solo tapa las cuatro esquinas de la caja.
    assert_removed(&outline(SIZE, 5.0, oval(73.0, 100.0)), &LOOSE[..1]);
}

#[test]
fn a_double_outline_is_not_text() {
    let (inner, outer) = (oval(68.0, 90.0), oval(75.0, 97.0));
    let double = |x: f32, y: f32| inner(x, y).abs().min(outer(x, y).abs());
    for stroke in [2.0, 3.0] {
        assert_removed(&outline(SIZE, stroke, double), &LOOSE);
    }
}

#[test]
fn the_tail_of_a_balloon_is_not_text() {
    // La cola queda fuera, la corta el borde de abajo o entra casi entera.
    let boxes = [
        [32.0, 34.0, 104.0, 146.0],
        [30.0, 32.0, 108.0, 168.0],
        [22.0, 24.0, 125.0, 184.0],
    ];
    for stroke in [2.0, 3.0] {
        assert_removed(&outline(SIZE, stroke, oval_with_tail), &boxes);
    }
}

#[test]
fn a_panel_border_is_not_text() {
    for stroke in [1.0, 3.0, 6.0] {
        let wide = [[32.0, 34.0, 120.0, 142.0]];
        assert_removed(&outline(SIZE, stroke, |x, _| x - 137.0), &wide);
        let diagonal = |x: f32, y: f32| (x + y * 0.3 - 170.0) / 1.044;
        assert_removed(&outline(SIZE, stroke, diagonal), &wide);
        let tall = [[30.0, 25.0, 113.0, 152.0]];
        assert_removed(&outline(SIZE, stroke, |_, y| y - 36.0), &tall);
    }
}

/// Lo que hay detrás del contorno no es el fondo del texto.
#[test]
fn the_drawing_behind_the_outline_does_not_matter() {
    let shape = oval(66.0, 86.0);
    let text = text();
    let inside = Layer::new(SIZE.0, SIZE.1, |x, y| shape(x, y) <= 0.0);
    let tone = Layer::screentone(SIZE.0, SIZE.1, 6.0, 1.5);
    let gray = Layer::new(SIZE.0, SIZE.1, |_, _| true);
    for (drawing, level) in [(&tone, 0), (&gray, 140)] {
        let canvas = Canvas::new(SIZE, &[255])
            .paint(drawing, &[level])
            .paint(&inside, &[255])
            .paint(&outline(SIZE, 4.0, &shape), &[0])
            .paint(&text, &[0]);
        for bbox in [[28.0, 30.0, 114.0, 150.0], [20.0, 20.0, 130.0, 170.0]] {
            assert_quality(&canvas.found(bbox), &text, Usable, 0.98, 0.98);
        }
    }
}

/// El texto y el contorno son de distinto color.
#[test]
fn the_outline_can_have_another_color() {
    let text = text();
    let found = Canvas::new(SIZE, &[255, 235, 190])
        .paint(&outline(SIZE, 5.0, oval(66.0, 86.0)), &[0, 0, 0])
        .paint(&text, &[200, 60, 60])
        .found(LOOSE[1]);
    assert_quality(&found, &text, Usable, 0.98, 0.98);
}

/// El umbral del texto vuelve a marcar el suavizado de un contorno más oscuro, y
/// también la trama. Solo puede cambiar los bordes del texto.
#[test]
fn a_darker_outline_leaves_nothing_in_the_mask() {
    let text = text();
    let shape = oval(66.0, 86.0);
    let stroke = outline(SIZE, 5.0, &shape);
    let tone = Layer::screentone(SIZE.0, SIZE.1, 6.0, 1.3);
    let inside = |x: f32, y: f32| shape(x, y) <= -12.0;
    let plain = Layer::new(SIZE.0, SIZE.1, inside);
    // Sin puntos cortados ni pegados al texto.
    let apart = Layer::text(SIZE, (45.0, 45.0), 36.0, 12.0);
    let colors: [&[u8]; 4] = [&[100], &[120], &[200, 60, 60], &[40, 110, 200]];
    for color in colors {
        let white = vec![255; color.len()];
        let black = vec![0; color.len()];
        let page = Canvas::new(SIZE, &white);
        let draw = |page: Canvas| page.paint(&stroke, &black).paint(&text, color);
        let toned = page.clone().paint(&tone, &black);
        let toned = toned.paint(&outside(&plain), &white).paint(&apart, &white);
        for bbox in LOOSE {
            let found = draw(page.clone()).found(bbox);
            assert_quality(&found, &text, Usable, 0.98, 0.98);
            assert_eq!(count_on(&found, &stroke), 0, "{color:?} {bbox:?}");
            let found = draw(toned.clone()).found(bbox);
            // La banda blanca que separa el texto de la trama es su contorno. El de los
            // tres puntos falta: miden casi como los de la trama.
            assert_quality(&found, &apart, Provisional, 0.94, 0.97);
            // Donde el contorno roza el trazo, comparten algún píxel suavizado.
            assert!(count_on(&found, &stroke) <= 3, "{color:?} {bbox:?}");
        }
    }
}

/// Todo lo que no es de `layer`.
fn outside(layer: &Layer) -> Layer {
    let mut outside = layer.clone();
    for level in &mut outside.level {
        *level = 1.0 - *level;
    }
    outside
}

/// Píxeles de la máscara que `layer` toca, aunque sea en parte.
fn count_on(found: &MaskProposal, layer: &Layer) -> usize {
    let [x, y, width, _] = extent(found).map(|side| side as usize);
    let bits = found.mask.bits().iter().enumerate();
    bits.filter(|&(index, &ink)| {
        let (column, row) = (x + index % width, y + index / width);
        ink && layer.level[row * layer.width + column] > 0.0
    })
    .count()
}

/// La tinta se compara con el interior del globo, no con toda la caja: un globo
/// casi lleno no se puede limpiar por holgada que sea.
#[test]
fn a_small_balloon_full_of_ink_is_doubtful() {
    // Dos columnas de cuatro bloques, más anchos que altos para que no sean puntos.
    let text = Layer::new(SIZE.0, SIZE.1, |x, y| {
        let (x, y) = (x - 47.0, y - 49.0);
        let inside = (0.0..76.0).contains(&x) && (0.0..112.0).contains(&y);
        inside && (2.0..36.0).contains(&(x % 38.0)) && (2.0..26.0).contains(&(y % 28.0))
    });
    let whole = [2.0, 2.0, 166.0, 206.0];
    let ink = text.level.iter().sum::<f32>();
    for (balloon, quality) in [((46.0, 64.0), Provisional), ((78.0, 98.0), Usable)] {
        let outline = outline(SIZE, 3.0, rectangle(balloon.0, balloon.1));
        let found = Canvas::new(SIZE, &[255])
            .paint(&outline, &[0])
            .paint(&text, &[0])
            .found(whole);
        assert_quality(&found, &text, quality, 0.98, 0.98);
        let share = ink / (4.0 * balloon.0 * balloon.1);
        assert_eq!(share > 0.45, quality == Provisional, "{share}");
        assert!(ink / (whole[2] * whole[3]) < 0.40);
    }
}

/// Un globo entero dentro de la caja también es dibujo.
#[test]
fn a_whole_balloon_in_the_box_is_not_text() {
    let whole = [3.0, 4.0, 164.0, 202.0];
    assert_removed(&outline(SIZE, 4.0, oval(66.0, 86.0)), &[whole]);
    assert_removed(&outline(SIZE, 4.0, rectangle(56.0, 76.0)), &[whole]);
    // Si no se cierra, no se puede quitar.
    let shape = oval(66.0, 86.0);
    let open = |x: f32, y: f32| if y > 180.0 { 9.0 } else { shape(x, y) };
    assert_kept(&outline(SIZE, 4.0, open), &text(), whole);
}

#[test]
fn an_outline_that_touches_a_letter_is_kept() {
    let text = text();
    for stroke in [2.0, 5.0, 8.0] {
        // Los trazos de más a la izquierda empiezan en 47, y los de abajo acaban
        // en 163. El contorno solo los roza o llega a cruzarlos.
        for depth in [0.5, 2.0, 5.0] {
            let left = 47.0 + depth - stroke / 2.0;
            let side = outline(SIZE, stroke, |x: f32, _: f32| x - left);
            assert_kept(&side, &text, LOOSE[1]);
            let arc = outline(SIZE, stroke, oval(CENTER.0 - left, 95.0));
            assert_kept(&arc, &text, LOOSE[1]);
            let bottom = 163.0 - depth + stroke / 2.0;
            let below = outline(SIZE, stroke, rectangle(56.0, bottom - CENTER.1));
            assert_kept(&below, &text, LOOSE[1]);
        }
    }
}

/// Lo que toca la línea es pequeño, pero sobresale: «。» y la punta de una raya
/// pegada al borde de la caja.
#[test]
fn a_mark_on_the_outline_is_kept() {
    let line = outline(SIZE, 4.0, |x, _| x - 137.0);
    let circle = |x: f32, y: f32| ((x - 130.5).hypot(y - 100.0) - 4.5).abs() <= 1.0;
    let dash = |x: f32, y: f32| (123.0..137.0).contains(&x) && (36.0..39.0).contains(&y);
    for mark in [&circle as &dyn Fn(f32, f32) -> bool, &dash] {
        let both = joined(text(), &Layer::new(SIZE.0, SIZE.1, mark));
        assert_kept(&line, &both, [32.0, 34.0, 120.0, 142.0]);
    }
}

/// Una caja que corta el texto por cualquier sitio no le quita nada.
#[test]
fn a_cut_letter_is_kept() {
    let text = text();
    let truth = text.truth();
    let canvas = Canvas::new(SIZE, &[255]).paint(&text, &[0]);
    let mut cut = 0;
    for left in (30..70).step_by(5) {
        for top in (30..75).step_by(5) {
            for (right, bottom) in [(140, 180), (118, 180), (140, 140), (104, 151)] {
                let ink = |x: usize, y: usize| truth[y * SIZE.0 + x];
                let on_border = (left..right).any(|x| ink(x, top) || ink(x, bottom - 1))
                    || (top..bottom).any(|y| ink(left, y) || ink(right - 1, y));
                let bbox = [left, top, right - left, bottom - top].map(|side| side as f32);
                let found = canvas.found(bbox);
                let quality = if on_border { Provisional } else { Usable };
                assert_quality(&found, &text, quality, 0.98, 0.98);
                cut += usize::from(on_border);
            }
        }
    }
    assert!(cut > 200, "{cut}");
}

/// La caja corta por la esquina una pata suelta, como la de «ハ», y lo que queda no
/// basta para saber que no es un contorno.
#[test]
fn a_letter_cut_at_a_corner_is_kept() {
    let size = (110, 160);
    let strokes = |strokes: &[[f32; 4]]| {
        Layer::new(size.0, size.1, |x, y| {
            let near = |&[ax, ay, bx, by]: &[f32; 4]| distance((x, y), (ax, ay), (bx, by)) <= 2.0;
            strokes.iter().any(near)
        })
    };
    let nothing = strokes(&[]);
    let bbox = [22.0, 30.0, 80.0, 120.0];
    let (cut, leg) = ([40.0, 20.0, 15.0, 60.0], [60.0, 46.0, 75.0, 76.0]);
    // El resto es una sola pieza.
    assert_kept(&nothing, &strokes(&[cut, leg]), bbox);
    // Hay otra letra, que llega cerca del mismo lado.
    let next = [28.0, 125.0, 52.0, 100.0];
    assert_kept(&nothing, &strokes(&[cut, leg, next]), bbox);
    // El resto son puntos.
    let dots = [55.0, 70.0, 85.0].map(|x| [x, 60.0, x, 60.0]);
    assert_kept(&nothing, &strokes(&[cut, dots[0], dots[1], dots[2]]), bbox);
    // Una punta que solo tapa la esquina.
    let far = [60.0, 125.0, 75.0, 100.0];
    let tip = [26.0, 22.0, 14.0, 40.0];
    assert_kept(&nothing, &strokes(&[tip, leg, far]), bbox);
    // «丨» cortada a lo largo, con un contorno en una esquina.
    let arc = strokes(&[[85.0, 25.0, 108.0, 60.0]]);
    let bar = [21.0, 70.0, 21.0, 100.0];
    assert_kept(&arc, &strokes(&[bar, leg, far]), bbox);
}

/// «ー», «一», «丨» y «！» se parecen a una línea.
#[test]
fn thin_letters_near_the_border_are_text() {
    let size = (110, 160);
    let bar = |x0: f32, y0: f32, x1: f32, y1: f32| {
        move |x: f32, y: f32| (x0..x1).contains(&x) && (y0..y1).contains(&y)
    };
    let column = |extra: &dyn Fn(f32, f32) -> bool| {
        let letters = Layer::text(size, (12.0, 45.0), 30.0, 3.0);
        joined(letters, &Layer::new(size.0, size.1, extra))
    };
    // Encima del texto, a la izquierda y a la derecha.
    let across = column(&bar(14.0, 25.0, 44.0, 28.0));
    let before = column(&bar(6.0, 50.0, 9.0, 80.0));
    let mark = bar(85.0, 50.0, 88.5, 72.0);
    let dot = bar(85.0, 77.0, 88.5, 81.0);
    let after = column(&|x, y| mark(x, y) || dot(x, y));
    for (text, near, cut) in [
        (&across, [6.0, 23.0, 82.0, 128.0], [18.0, 20.0, 70.0, 130.0]),
        (&before, [4.0, 38.0, 88.0, 112.0], [4.0, 60.0, 88.0, 90.0]),
        (&after, [6.0, 40.0, 84.0, 112.0], [6.0, 60.0, 84.0, 92.0]),
    ] {
        let canvas = Canvas::new(size, &[255]).paint(text, &[0]);
        assert_quality(&canvas.found(near), text, Usable, 0.98, 0.98);
        assert_quality(&canvas.found(cut), text, Provisional, 0.98, 0.98);
    }
    // Una caja estrecha corta «一» por los dos lados y deja «！» centrado.
    let narrow = Layer::new(size.0, size.1, |x, y| {
        bar(40.0, 40.0, 72.0, 43.0)(x, y)
            || bar(54.0, 65.0, 58.0, 85.0)(x, y)
            || bar(54.0, 90.0, 58.0, 94.0)(x, y)
    });
    let empty = Layer::new(size.0, size.1, |_, _| false);
    assert_kept(&empty, &narrow, [43.0, 30.0, 26.0, 75.0]);
    // Lo mismo con una raya de dos letras.
    let dash = column(&bar(8.0, 25.0, 68.0, 28.0));
    assert_kept(&empty, &dash, [11.0, 15.0, 54.0, 140.0]);
}

/// El marco de «国» rodea el resto de la letra, como un globo.
#[test]
fn the_frame_of_a_letter_is_text() {
    let frame = |x: f32, y: f32| {
        let distance = rectangle(18.0, 18.0)(x, y + 40.0).abs();
        let cross = (x - CENTER.0).abs() <= 2.0 && (y - 65.0).abs() <= 9.0;
        let line = (y - 65.0).abs() <= 2.0 && (x - CENTER.0).abs() <= 9.0;
        distance <= 1.8 || cross || line
    };
    let alone = Layer::new(SIZE.0, SIZE.1, frame);
    let bar = |x: f32, y: f32| (x - 85.0).abs() <= 14.0 && (y - 100.0).abs() <= 2.0;
    let more = Layer::new(SIZE.0, SIZE.1, |x, y| frame(x, y) || bar(x, y));
    // Sola no se distingue de un globo con una letra; cortada, tampoco.
    assert_kept(&nothing(), &alone, [55.0, 35.0, 60.0, 60.0]);
    assert_kept(&nothing(), &alone, [55.0, 50.0, 60.0, 50.0]);
    assert_kept(&nothing(), &more, [55.0, 52.0, 60.0, 70.0]);
    let found = Canvas::new(SIZE, &[255]).paint(&more, &[0]);
    assert_quality(
        &found.found([55.0, 35.0, 60.0, 80.0]),
        &more,
        Usable,
        0.98,
        0.98,
    );
}

/// Un trazo curvado hacia el texto puede ser de una letra como «つ».
#[test]
fn a_stroke_that_bends_towards_the_text_is_kept() {
    let (left, top) = (24.0, 24.0);
    let bend = outline(SIZE, 4.0, |x, y| (x - left).hypot(y - top) - 18.0);
    assert_kept(
        &nothing(),
        &joined(text(), &bend),
        [left, top, 112.0, 152.0],
    );
}

/// Una caja con dos textos separados por una línea no pierde ninguno.
#[test]
fn text_on_both_sides_of_a_line_is_kept() {
    // Del segundo solo entra una raya, y la corta el borde.
    let line = outline(SIZE, 3.0, |x, _| x - 134.0);
    let dash = |x: f32, y: f32| x > 142.0 && (y - 100.0).abs() <= 2.0;
    let both = joined(text(), &Layer::new(SIZE.0, SIZE.1, dash));
    assert_kept(&line, &both, [32.0, 34.0, 120.0, 142.0]);

    let line = outline(SIZE, 3.0, |x, _| x - 84.0);
    for (x, size) in [(12.0, 24.0), (12.0, 10.0)] {
        let first = Layer::text(SIZE, (x, 60.0), size, 2.5);
        let second = Layer::text(SIZE, (95.0, 60.0), 26.0, 2.5);
        assert_kept(&line, &joined(first, &second), [5.0, 30.0, 160.0, 150.0]);
    }
}

/// Páginas dibujadas con las cajas que da el detector: el texto de cada globo es
/// lo oscuro de dentro de su elipse, dada por dos esquinas.
#[test]
fn the_boxes_of_the_detector_give_usable_masks() {
    let pages = [
        (color_page(), [[230, 40, 410, 300], [40, 430, 200, 690]]),
        (gray_page(), [[400, 45, 590, 285], [50, 360, 220, 590]]),
    ];
    for (page, ovals) in pages {
        let (width, height) = (page.size().width() as usize, page.size().height() as usize);
        let channels = page.view().format().channels();
        let boxes = detect(&page)
            .into_iter()
            .filter(|detection| detection.class == DetectionClass::TextBubble);
        let boxes: Vec<_> = boxes.map(|detection| detection.bbox).collect();
        assert_eq!(boxes.len(), ovals.len());
        for bbox in boxes {
            let middle = bbox.x() + bbox.width() / 2.0;
            let oval = ovals
                .iter()
                .find(|oval| (oval[0]..oval[2]).contains(&(middle as i32)));
            let [left, top, right, bottom] = oval.unwrap().map(|side| side as f32);
            let truth: Vec<bool> = (0..width * height)
                .map(|index| {
                    let (x, y) = ((index % width) as f32, (index / width) as f32);
                    let x = (x - (left + right) / 2.0) / ((right - left) / 2.0 - 8.0);
                    let y = (y - (top + bottom) / 2.0) / ((bottom - top) / 2.0 - 8.0);
                    // El verde separa el rojo y el azul del amarillo claro.
                    let level = page.view().data()[index * channels + channels / 2];
                    x.hypot(y) < 1.0 && level < 128
                })
                .collect();
            let found = crate::text_mask::text_mask(&page.view(), bbox)
                .unwrap()
                .unwrap();
            let (coverage, precision) = measure(&found, &truth, width);
            assert_eq!(found.quality, Usable);
            assert!(
                coverage >= 0.95 && precision >= 0.90,
                "{coverage} {precision}"
            );
        }
    }
}
