//! Recorte RGB sobre el que se buscan y se leen las líneas.

use musubi_domain::geometry::PixelRect;
use musubi_domain::image::ImageView;

use crate::raster::area::Area;
use crate::resize::{Resizer, resize};

pub(crate) struct Picture {
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// RGB intercalado, por filas.
    pub(crate) data: Vec<u8>,
}

/// Giro que endereza un texto: coseno y seno de su inclinación, positiva si baja hacia la
/// derecha.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Tilt {
    pub(crate) cos: f64,
    pub(crate) sin: f64,
}

impl Picture {
    /// Píxeles de la página, reducidos si algún lado pasa de `max_side`. Recorre la página
    /// fila a fila: la memoria depende de `max_side` y no del área del recorte.
    pub(crate) fn cut(image: &ImageView<'_>, crop: PixelRect, max_side: usize) -> Self {
        let channels = image.format().channels();
        let (width, height) = (crop.size().width() as usize, crop.size().height() as usize);
        let left = crop.origin().x as usize * channels;
        let stride = image.size().width() as usize * channels;
        let rows = image.data().chunks_exact(stride);
        let rows = rows.skip(crop.origin().y as usize).take(height);
        let rows = rows.map(|row| &row[left..left + width * channels]);

        let longest = width.max(height);
        if longest <= max_side {
            let data = rows.flatten().copied().collect();
            return Self {
                width,
                height,
                data: to_rgb(data, channels),
            };
        }
        let reduce = |side: usize| (side * max_side / longest).max(1);
        let output = (reduce(width), reduce(height));
        let mut resizer = Resizer::new((width, height), channels, output);
        rows.for_each(|row| resizer.push(row));
        Self {
            width: output.0,
            height: output.1,
            data: to_rgb(resizer.finish(), channels),
        }
    }

    pub(crate) fn whole(&self) -> Area {
        Area {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    /// Mediana de cada canal en el borde: el papel, aunque lo crucen un globo o una trama.
    pub(crate) fn background(&self) -> [u8; 3] {
        let mut counts = [[0_usize; 256]; 3];
        let mut total = 0;
        for (index, pixel) in self.data.as_chunks::<3>().0.iter().enumerate() {
            let (x, y) = (index % self.width, index / self.width);
            if x == 0 || y == 0 || x + 1 == self.width || y + 1 == self.height {
                total += 1;
                for (counts, &level) in counts.iter_mut().zip(pixel) {
                    counts[usize::from(level)] += 1;
                }
            }
        }
        counts.map(|counts| {
            let mut below = 0;
            let median = counts.iter().position(|count| {
                below += count;
                below * 2 >= total
            });
            median.unwrap_or(255) as u8
        })
    }

    pub(crate) fn part(&self, area: Area) -> Self {
        let rows = area.rows(self.width);
        let data = rows.flat_map(|row| &self.data[3 * row.start..3 * row.end]);
        Self {
            width: area.width(),
            height: area.height(),
            data: data.copied().collect(),
        }
    }

    /// Si los niveles de cada canal apenas cambian: no hay nada dibujado.
    pub(crate) fn is_flat(&self) -> bool {
        const NOISE: u8 = 40;
        (0..3).all(|channel| {
            let levels = self.data.iter().skip(channel).step_by(3);
            let (low, high) = levels.fold((255, 0), |(low, high), &x| (x.min(low), x.max(high)));
            high <= low || high - low <= NOISE
        })
    }

    pub(crate) fn resized(&self, output: (usize, usize)) -> Vec<u8> {
        resize(&self.data, (self.width, self.height), 3, output)
    }

    /// Con un marco de `margin` píxeles de `color`.
    pub(crate) fn framed(&self, margin: usize, color: [u8; 3]) -> Self {
        let width = self.width + 2 * margin;
        let height = self.height + 2 * margin;
        let mut data = color.repeat(width * height);
        for (y, row) in self.data.chunks_exact(3 * self.width).enumerate() {
            let start = 3 * ((y + margin) * width + margin);
            data[start..start + row.len()].copy_from_slice(row);
        }
        Self {
            width,
            height,
            data,
        }
    }

    /// Enderezada entera, con interpolación bicúbica y `color` en lo que queda fuera.
    pub(crate) fn straightened(&self, tilt: Tilt, color: [u8; 3]) -> Self {
        let Tilt { cos, sin } = tilt;
        let (input_width, input_height) = (self.width as f64, self.height as f64);
        let width = (input_width * cos + input_height * sin.abs()).ceil();
        let height = (input_width * sin.abs() + input_height * cos).ceil();
        let mut data = Vec::with_capacity(3 * width as usize * height as usize);
        for y in 0..height as usize {
            let dy = y as f64 + 0.5 - height / 2.0;
            for x in 0..width as usize {
                let dx = x as f64 + 0.5 - width / 2.0;
                let source_x = cos * dx - sin * dy + input_width / 2.0 - 0.5;
                let source_y = sin * dx + cos * dy + input_height / 2.0 - 0.5;
                data.extend(self.sample(source_x, source_y, color));
            }
        }
        Self {
            width: width as usize,
            height: height as usize,
            data,
        }
    }

    fn sample(&self, x: f64, y: f64, outside: [u8; 3]) -> [u8; 3] {
        let (left, top) = (x.floor(), y.floor());
        let (columns, rows) = (cubic(x - left), cubic(y - top));
        let (left, top) = (left as i64 - 1, top as i64 - 1);
        let mut sums = [0.0; 3];
        for (row, y) in rows.iter().zip(top..) {
            for (column, x) in columns.iter().zip(left..) {
                let pixel = self.pixel(x, y).unwrap_or(outside);
                for (sum, level) in sums.iter_mut().zip(pixel) {
                    *sum += row * column * f64::from(level);
                }
            }
        }
        sums.map(|sum| sum.round().clamp(0.0, 255.0) as u8)
    }

    fn pixel(&self, x: i64, y: i64) -> Option<[u8; 3]> {
        let x = usize::try_from(x).ok().filter(|&x| x < self.width)?;
        let y = usize::try_from(y).ok().filter(|&y| y < self.height)?;
        let start = 3 * (y * self.width + x);
        Some([self.data[start], self.data[start + 1], self.data[start + 2]])
    }
}

/// Pesos de los cuatro píxeles alrededor de una posición, con el filtro de PIL (a = −0,5).
fn cubic(offset: f64) -> [f64; 4] {
    [1.0 + offset, offset, 1.0 - offset, 2.0 - offset].map(|distance| {
        if distance < 1.0 {
            (1.5 * distance - 2.5) * distance * distance + 1.0
        } else {
            ((-0.5 * distance + 2.5) * distance - 4.0) * distance + 2.0
        }
    })
}

/// Una página gris repite su canal.
fn to_rgb(data: Vec<u8>, channels: usize) -> Vec<u8> {
    if channels == 3 {
        return data;
    }
    data.into_iter().flat_map(|level| [level; 3]).collect()
}
