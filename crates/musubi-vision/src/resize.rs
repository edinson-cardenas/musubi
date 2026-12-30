//! Redimensionado bilineal con antialias, con los mismos valores que PIL.
//!
//! Los modelos se entrenaron con imágenes redimensionadas por PIL. Se reproduce
//! su aritmética: pesos en coma fija de 22 bits y dos pasadas, primero en
//! horizontal, que redondean a 8 bits. Pillow 13 empieza en vertical con algunos
//! tamaños, y entonces algún valor difiere en 1 de 255. Los pesos solo usan
//! operaciones básicas de `f64`, así que el resultado es el mismo en todas las
//! plataformas.
//!
//! La página se recorre una vez, fila a fila, y cada una se suma a las filas de
//! salida que la usan. La memoria depende de la salida y de los pesos, que son
//! unos dos por píxel de un lado de la página, no de su área.

use std::collections::VecDeque;

const PRECISION_BITS: u32 = 22;
const HALF: i32 = 1 << (PRECISION_BITS - 1);

/// Píxeles de origen que forman uno de salida y sus pesos.
struct Contribution {
    first: usize,
    weights: Vec<i32>,
}

impl Contribution {
    /// La del píxel `index` al llevar un lado de `input` píxeles a `output`.
    fn new(input: usize, output: usize, index: usize) -> Self {
        let scale = input as f64 / output as f64;
        // Al ampliar, el filtro no se estrecha.
        let support = scale.max(1.0);
        let center = (index as f64 + 0.5) * scale;
        let first = (center - support + 0.5).max(0.0) as usize;
        let last = ((center + support + 0.5) as usize).min(input);
        let weight = |x: usize| (1.0 - ((x as f64 - center + 0.5) / support).abs()).max(0.0);
        let total: f64 = (first..last).map(weight).sum();
        let fixed = f64::from(1_u32 << PRECISION_BITS);
        let weights = (first..last).map(|x| (weight(x) / total * fixed + 0.5) as i32);
        Self {
            first,
            weights: weights.collect(),
        }
    }

    fn end(&self) -> usize {
        self.first + self.weights.len()
    }
}

/// Redimensionado en curso: recibe las filas de la página de arriba abajo.
pub(crate) struct Resizer {
    channels: usize,
    height: usize,
    output: (usize, usize),
    columns: Vec<Contribution>,
    /// La fila recibida, ya con el ancho de la salida.
    row: Vec<u8>,
    received: usize,
    /// Primera fila de salida sin empezar, si queda alguna.
    next: Option<Contribution>,
    started: usize,
    /// Filas de salida a las que aún les faltan filas de la página. Las sumas
    /// caben en `i32`: los pesos suman 2²² y las muestras no pasan de 255.
    pending: VecDeque<(Contribution, Vec<i32>)>,
    result: Vec<u8>,
}

impl Resizer {
    pub(crate) fn new(
        (width, height): (usize, usize),
        channels: usize,
        output: (usize, usize),
    ) -> Self {
        let columns = (0..output.0).map(|index| Contribution::new(width, output.0, index));
        Self {
            channels,
            height,
            output,
            columns: columns.collect(),
            row: vec![0; output.0 * channels],
            received: 0,
            next: (output.1 > 0).then(|| Contribution::new(height, output.1, 0)),
            started: 0,
            pending: VecDeque::new(),
            result: Vec::with_capacity(output.0 * output.1 * channels),
        }
    }

    pub(crate) fn push(&mut self, source: &[u8]) {
        let (targets, channels) = (self.row.chunks_exact_mut(self.channels), self.channels);
        for (target, column) in targets.zip(&self.columns) {
            for (channel, target) in target.iter_mut().enumerate() {
                let samples = source[column.first * channels + channel..].iter();
                let weighted = samples.step_by(channels).zip(&column.weights);
                let sum: i32 = weighted.map(|(&s, &weight)| i32::from(s) * weight).sum();
                *target = round(sum + HALF);
            }
        }
        while let Some(line) = self.next.take_if(|line| line.first <= self.received) {
            self.pending.push_back((line, vec![HALF; self.row.len()]));
            self.started += 1;
            let is_left = self.started < self.output.1;
            self.next =
                is_left.then(|| Contribution::new(self.height, self.output.1, self.started));
        }
        for (line, sums) in &mut self.pending {
            let weight = line.weights[self.received - line.first];
            for (sum, &sample) in sums.iter_mut().zip(&self.row) {
                *sum += i32::from(sample) * weight;
            }
        }
        self.received += 1;
        while let Some((_, sums)) = self
            .pending
            .pop_front_if(|(line, _)| line.end() == self.received)
        {
            self.result.extend(sums.into_iter().map(round));
        }
    }

    /// Valores reservados además de la salida: pesos, fila en curso y sumas.
    #[cfg(test)]
    pub(crate) fn working_values(&self) -> usize {
        let columns = self.columns.iter().map(|column| column.weights.len());
        let lines = self.pending.iter();
        let lines = lines.map(|(line, sums)| line.weights.len() + sums.len());
        columns.chain(lines).sum::<usize>() + self.row.len()
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        debug_assert_eq!(self.received, self.height);
        self.result
    }
}

/// Lleva `data`, con sus canales intercalados, a `output` (ancho y alto).
pub(crate) fn resize(
    data: &[u8],
    (width, height): (usize, usize),
    channels: usize,
    output: (usize, usize),
) -> Vec<u8> {
    debug_assert_eq!(data.len(), width * height * channels);
    let mut resizer = Resizer::new((width, height), channels, output);
    for row in data.chunks_exact(width * channels) {
        resizer.push(row);
    }
    resizer.finish()
}

/// `sum` ya lleva sumada la mitad de la unidad.
fn round(sum: i32) -> u8 {
    (sum >> PRECISION_BITS).clamp(0, 255) as u8
}
