//! Redimensionado bicúbico de un recorte cuadrado, con los pesos de PIL.

/// Lleva un plano de lado `input` a lado `output`. Al reducir, el filtro se ensancha.
pub(crate) fn resize(plane: &[f32], input: usize, output: usize) -> Vec<f32> {
    let weights: Vec<_> = (0..output).map(|i| weights(input, output, i)).collect();
    // Redimensiona las filas y las deja como columnas: dos veces dan los dos ejes.
    let pass = |plane: &[f32]| {
        let mut turned = Vec::with_capacity(plane.len() / input * output);
        for (first, weights) in &weights {
            turned.extend(plane.chunks_exact(input).map(|row| {
                let samples = row[*first..].iter().zip(weights);
                samples.map(|(sample, weight)| sample * weight).sum::<f32>()
            }));
        }
        turned
    };
    pass(&pass(plane))
}

/// Primer píxel de origen que forma el píxel `index` de la salida y los pesos desde él.
fn weights(input: usize, output: usize, index: usize) -> (usize, Vec<f32>) {
    let scale = input as f64 / output as f64;
    let stretch = scale.max(1.0);
    let center = (index as f64 + 0.5) * scale;
    let first = (center - 2.0 * stretch + 0.5).max(0.0) as usize;
    let last = ((center + 2.0 * stretch + 0.5) as usize).min(input);
    let weight = |x: usize| bicubic((x as f64 + 0.5 - center) / stretch);
    let total: f64 = (first..last).map(weight).sum();
    let weights = (first..last).map(|x| (weight(x) / total) as f32);
    (first, weights.collect())
}

fn bicubic(distance: f64) -> f64 {
    let x = distance.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

/// Amplía una máscara cuadrada sin perder nada: marca cada píxel de la salida que toca
/// alguno marcado, aunque sea en parte.
pub(crate) fn enlarge_mask(mask: &[bool], input: usize, output: usize) -> Vec<bool> {
    let span = |i: usize| i * input / output..((i + 1) * input).div_ceil(output);
    let mut enlarged = Vec::with_capacity(output * output);
    for y in 0..output {
        for x in 0..output {
            enlarged.push(span(y).any(|y| mask[y * input..][span(x)].contains(&true)));
        }
    }
    enlarged
}
