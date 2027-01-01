//! Las operaciones rápidas del globo frente a una versión simple y lenta, en máscaras
//! pequeñas.

use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize};
use musubi_domain::image::{ImageView, PixelFormat};

use crate::bubble::group::zone;
use crate::bubble::necks::Relief;
use crate::bubble::region::{Background, OpenPixels, join_letters};
use crate::raster::flood::{flood, flood_while};
use crate::raster::window::closed;

type Size = (usize, usize);

/// Con una fila, una columna y a cada lado de los 64 píxeles que se miran a la vez.
const SIZES: [Size; 11] = [
    (1, 1),
    (1, 9),
    (9, 1),
    (2, 2),
    (7, 5),
    (129, 1),
    (1, 129),
    (63, 6),
    (64, 6),
    (65, 6),
    (129, 7),
];

/// Un valor de 0 a 99 por píxel. Cada `seed` da un dibujo.
fn noise(seed: usize, index: usize) -> usize {
    let mixed = (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (seed as u64) << 17;
    (mixed.wrapping_mul(0xD6E8_FEB8_6659_FD93) >> 40) as usize % 100
}

/// Máscaras de cada tamaño, de casi vacías a llenas, con manchas y con ruido.
fn masks() -> impl Iterator<Item = (Size, Vec<bool>, String)> {
    SIZES.into_iter().enumerate().flat_map(|(seed, size)| {
        [0, 30, 60, 85, 97, 100]
            .into_iter()
            .flat_map(move |density| {
                [1, 3].map(|block| {
                    let at = |i: usize| i / size.0 / block * 200 + i % size.0 / block;
                    let pixels = 0..size.0 * size.1;
                    let mask = pixels.map(|i| noise(seed, at(i)) < density).collect();
                    let name = format!("{size:?}, densidad {density}, bloques de {block}");
                    (size, mask, name)
                })
            })
    })
}

/// Vecinos de lado, sin más atajos.
fn beside((width, height): Size, index: usize) -> impl Iterator<Item = usize> {
    let (x, y) = (index % width, index / width);
    (0..width * height).filter(move |i| (i % width).abs_diff(x) + (i / width).abs_diff(y) == 1)
}

/// Crece hasta que no cambia nada.
fn slow_flood(size: Size, starts: &[usize], mask: &[bool]) -> Vec<bool> {
    let mut reached = vec![false; mask.len()];
    let mut pending: Vec<usize> = starts.iter().copied().filter(|&i| mask[i]).collect();
    while let Some(index) = pending.pop() {
        if !std::mem::replace(&mut reached[index], true) {
            pending.extend(beside(size, index).filter(|&i| mask[i]));
        }
    }
    reached
}

#[test]
fn a_flood_reaches_the_same_as_pixel_by_pixel() {
    for (size, mask, name) in masks() {
        let last = mask.len() - 1;
        for starts in [
            vec![],
            vec![0],
            vec![last / 2],
            vec![0, last / 2, last, last],
        ] {
            let expected = slow_flood(size, &starts, &mask);
            let found = flood(size, starts.iter().copied(), |i| mask[i]);
            assert_eq!(found, expected, "{name}, desde {starts:?}");

            // Los tramos no se repiten y, juntos, son lo alcanzado.
            let mut spans = Vec::new();
            let mut visited = vec![false; mask.len()];
            let is_open = |x: usize, y: usize| mask[y * size.0 + x];
            let found = flood_while(size, starts.iter().copied(), is_open, |reached, y, xs| {
                spans.push((y, xs.clone()));
                let span = &mut visited[y * size.0..][xs];
                assert!(!span.is_empty() && span.iter().all(|&set| !set), "{name}");
                span.fill(true);
                assert_eq!(reached, visited, "{name}");
                true
            });
            assert_eq!(found.as_ref(), Some(&expected), "{name}");
            assert_eq!(visited, expected, "{name}");

            // Se deja en el tramo que lo pide, sin visitar otro.
            for stop in [1, spans.len() / 2, spans.len()] {
                let mut visits = 0;
                let found = flood_while(size, starts.iter().copied(), is_open, |_, _, _| {
                    visits += 1;
                    visits != stop
                });
                let is_stopped = (1..=spans.len()).contains(&stop);
                assert_eq!(found.is_none(), is_stopped, "{name}, en el {stop}");
                let expected = if is_stopped { stop } else { spans.len() };
                assert_eq!(visits, expected, "{name}, en el {stop}");
            }
        }
    }
}

/// Alturas por su definición: el camino más corto a una pared. Entre dos píxeles mide
/// tres por cada paso de lado y cuatro por cada uno en diagonal.
fn slow_heights(mask: &[bool], (width, height): Size, walls: [bool; 4]) -> Vec<u16> {
    let [left, top, right, bottom] = walls;
    (0..mask.len())
        .map(|index| {
            if !mask[index] {
                return 0;
            }
            let (x, y) = (index % width, index / width);
            let to_wall = (0..mask.len()).filter(|&i| !mask[i]).map(|i| {
                let (dx, dy) = ((i % width).abs_diff(x), (i / width).abs_diff(y));
                3 * dx.max(dy) + dx.min(dy)
            });
            let sides = [
                (left, x + 1),
                (top, y + 1),
                (right, width - x),
                (bottom, height - y),
            ];
            let to_side = sides
                .into_iter()
                .filter(|side| side.0)
                .map(|side| 3 * side.1);
            let nearest = to_wall.chain(to_side).min();
            nearest.map_or(u16::MAX, |nearest| nearest as u16)
        })
        .collect()
}

#[test]
fn the_relief_is_the_distance_to_the_nearest_wall() {
    for (size, mask, name) in masks() {
        let (width, height) = size;
        for sides in 0..16 {
            let walls = [1, 2, 4, 8].map(|side| sides & side != 0);
            let name = format!("{name}, paredes {walls:?}");
            let relief = Relief::new(&mask, size, walls);
            let expected = slow_heights(&mask, size, walls);
            // El borde de más, a cero.
            let wide = width + 2;
            let inside = |index: usize| {
                let (x, y) = (index % wide, index / wide);
                let is_inside = (1..=width).contains(&x) && (1..=height).contains(&y);
                is_inside.then(|| (y - 1) * width + x - 1)
            };
            let height_at = |index: usize| inside(index).map_or(0, |index| expected[index]);
            let heights: Vec<u16> = (0..wide * (height + 2)).map(height_at).collect();
            assert_eq!(relief.heights, heights, "{name}");

            let mut order: Vec<usize> = (0..heights.len()).filter(|&i| heights[i] > 0).collect();
            // La ordenación conserva el orden por filas de los iguales.
            order.sort_by(|&a, &b| heights[b].cmp(&heights[a]));
            let found: Vec<usize> = relief.by_height().iter().map(|&i| i as usize).collect();
            assert_eq!(found, order, "{name}");

            let [left, top, right, bottom] = walls;
            order.retain(|&index| {
                let (x, y) = (index % wide, index / wide);
                (x == 1 && !left)
                    || (y == 1 && !top)
                    || (x == width && !right)
                    || (y == height && !bottom)
            });
            assert_eq!(relief.exits(walls), order, "{name}");
        }
    }
}

/// Solo se cierra la máscara cerca de la tinta: el resultado es el de cerrarla entera.
#[test]
fn letters_are_joined_like_closing_the_whole_mask() {
    for (size, mask, name) in masks().chain([large_mask()]) {
        let pixels = size.0 * size.1;
        let (right, bottom) = (size.0 - 1, size.1 - 1);
        for (case, ink) in [
            (0, vec![false; pixels]),
            (1, (0..pixels).map(|i| noise(77, i) < 20).collect()),
            // Una mancha en cada esquina y en el centro.
            (2, spot(size, (0, 0))),
            (3, spot(size, (right, bottom))),
            (4, spot(size, (right / 2, bottom / 2))),
        ] {
            let closed = closed(&mask, size, 4);
            let pairs = mask.iter().zip(closed.iter().zip(&ink));
            let expected = pairs.map(|(&set, (&closed, &ink))| set || (closed && ink));
            let expected: Vec<bool> = expected.collect();
            let mut found = mask.clone();
            join_letters(&mut found, &ink, size);
            assert_eq!(found, expected, "{name}, tinta {case}");
        }
    }
}

/// Más ancha y más alta que la tinta con su margen.
fn large_mask() -> (Size, Vec<bool>, String) {
    let size = (70, 50);
    let mask = (0..size.0 * size.1).map(|i| noise(5, i) < 8).collect();
    (size, mask, "grande".to_owned())
}

fn spot((width, height): Size, (x, y): Size) -> Vec<bool> {
    let pixels = 0..width * height;
    pixels
        .map(|i| (i % width).abs_diff(x) < 6 && (i / width).abs_diff(y) < 5)
        .collect()
}

/// Mirar el fondo de 64 en 64 píxeles da lo mismo que píxel a píxel, en cualquier parte de
/// la página.
#[test]
fn the_open_pixels_are_those_close_to_the_background() {
    let page = PixelSize::new(200, 12).unwrap();
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let channels = format.channels();
        // Un fondo de niveles conocidos en la esquina y ruido en lo demás.
        let levels = [200, 120, 60];
        let data: Vec<u8> = (0..200 * 12 * channels)
            .map(|i| {
                let (pixel, channel) = (i / channels, i % channels);
                let is_plain = pixel % 200 < 10 && pixel / 200 < 10;
                let change = noise(channel, pixel) as i32 - 50;
                (levels[channel] + if is_plain { 0 } else { change }) as u8
            })
            .collect();
        let image = ImageView::new(page, format, &data).unwrap();
        let area = |x: u32, y: u32, width: u32, height: u32| {
            PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).unwrap()).unwrap()
        };
        let background = Background::new(&image, area(0, 0, 10, 10));
        for width in [1, 63, 64, 65, 129] {
            for (left, top) in [(0, 0), (17, 3), (200 - width, 5)] {
                let mut pixels = OpenPixels::new(&image, &background, area(left, top, width, 7));
                let mut counts = [0; 2];
                // Al revés, para empezar por el final de un bloque.
                for (x, y) in (0..7).flat_map(|y| (0..width).rev().map(move |x| (x, y))) {
                    let index = ((top + y) * 200 + left + x) as usize * channels;
                    let pixel = &data[index..index + channels];
                    let mut far = pixel.iter().zip(levels);
                    let expected = far.all(|(&a, b)| i32::from(a).abs_diff(b) < 48);
                    let found = pixels.is_open(x as usize, y as usize);
                    assert_eq!(
                        found, expected,
                        "{format:?}, {width} en {left}, {top}: {x}, {y}"
                    );
                    counts[usize::from(expected)] += 1;
                }
                assert!(width == 1 || counts.iter().all(|&count| count > 0));
            }
        }
    }
}

/// La zona rodea su centro sin salir de la página ni pasar de 16 Mpx.
#[test]
fn the_zone_is_as_large_as_the_page_and_the_limit_allow() {
    // Página, y lados de la zona.
    for (page, sides) in [
        ((300, 200), (300, 200)),
        ((4000, 4000), (4000, 4000)),
        ((4001, 4001), (4000, 4000)),
        ((6000, 9000), (4000, 4000)),
        ((1000, 60_000), (1000, 16_000)),
        ((60_000, 1000), (16_000, 1000)),
        ((1, 65_536), (1, 65_536)),
        ((65_536, 1), (65_536, 1)),
        ((3999, 30_000), (3999, 4001)),
        ((30_000, 3999), (4001, 3999)),
    ] {
        let size = PixelSize::new(page.0, page.1).unwrap();
        let at = |x: u32, y: u32| {
            let zone = zone(PixelPoint { x, y }, size);
            let (origin, size) = (zone.origin(), zone.size());
            assert_eq!((size.width(), size.height()), sides, "{page:?}");
            (origin.x, origin.y)
        };
        let far = (page.0 - sides.0, page.1 - sides.1);
        let middle = |page: u32, side: u32| (page / 2).saturating_sub(side / 2).min(page - side);
        let middle = (middle(page.0, sides.0), middle(page.1, sides.1));
        let (x, y) = (page.0 / 2, page.1 / 2);
        assert_eq!(at(x, y), middle, "{page:?}, centro");
        assert_eq!(at(0, y), (0, middle.1), "{page:?}, izquierda");
        assert_eq!(at(page.0 - 1, y), (far.0, middle.1), "{page:?}, derecha");
        assert_eq!(at(x, 0), (middle.0, 0), "{page:?}, arriba");
        assert_eq!(at(x, page.1 - 1), (middle.0, far.1), "{page:?}, abajo");
    }
}
