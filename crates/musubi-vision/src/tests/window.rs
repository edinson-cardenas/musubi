//! Ventanas alrededor de cada píxel frente al cálculo directo.

use crate::raster::window::{closed, opened, window_sums};

/// Con un radio mayor que la imagen la ventana es toda la imagen, y no se recorre
/// nada más: con el último radio, la prueba no acabaría.
#[test]
fn any_radius_gives_the_direct_sum() {
    for (width, height) in [(1, 1), (7, 5), (1, 9), (9, 1), (3, 40)] {
        let value = |index: usize| (index % 4 != 1).then_some((index * 37 % 251) as u8);
        for radius in [0, 1, 2, 4, 5, 8, 9, 39, 40, 41, 1 << 40] {
            let mut next = 0;
            window_sums((width, height), radius, value, |index, sum, count| {
                assert_eq!(index, next);
                next += 1;
                let (x, y) = (index % width, index / width);
                let near = (0..width * height).filter(|other| {
                    (other % width).abs_diff(x) <= radius && (other / width).abs_diff(y) <= radius
                });
                let values: Vec<u64> = near.filter_map(value).map(u64::from).collect();
                let expected = (values.iter().sum(), values.len() as u64);
                assert_eq!((sum, count), expected, "{width}×{height}, radio {radius}");
            });
            assert_eq!(next, width * height);
        }
    }
}

/// Cerrar y abrir una máscara, frente a mirar toda la ventana de cada píxel.
#[test]
fn any_radius_closes_and_opens_like_the_direct_window() {
    for (width, height) in [(1, 1), (7, 5), (1, 9), (9, 1), (3, 40), (23, 17)] {
        for density in [2, 5, 11] {
            let noise = |index: usize| (index * 7919 + index / 3 * 104_729) % 13 < density;
            let mask: Vec<bool> = (0..width * height).map(noise).collect();
            for radius in [0, 1, 2, 3, 4, 5, 8, 9, 39, 40, 41, 1 << 40] {
                // Los que tienen `is_set` en alguna parte de su ventana.
                let any = |mask: &[bool], is_set: bool| -> Vec<bool> {
                    let near = |index: usize, other: usize| {
                        (other % width).abs_diff(index % width) <= radius
                            && (other / width).abs_diff(index / width) <= radius
                    };
                    let all = 0..width * height;
                    let found = |index| all.clone().any(|i| mask[i] == is_set && near(index, i));
                    all.clone().map(found).collect()
                };
                let inverse = |mask: Vec<bool>| mask.into_iter().map(|set| !set).collect();
                let size = (width, height);
                let name = format!("{width}×{height}, densidad {density}, radio {radius}");
                let expected: Vec<bool> = inverse(any(&any(&mask, true), false));
                assert_eq!(closed(&mask, size, radius), expected, "{name}");
                let shrunk: Vec<bool> = inverse(any(&mask, false));
                let expected = any(&shrunk, true);
                assert_eq!(opened(mask.clone(), size, radius), expected, "{name}");
            }
        }
    }
}
