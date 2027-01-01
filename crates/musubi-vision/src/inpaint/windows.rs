//! Relleno con el modelo, que recibe recortes cuadrados de [`INPUT_SIZE`].
//!
//! Medido en S4.3 con tramas y dibujos: reducir el recorte borra las tramas finas, y
//! ampliarlo mejora casi todas. Por eso un área pequeña se amplía hasta llenar la entrada
//! y una grande se rellena por ventanas a la escala de la página.

use std::ops::Range;

use musubi_domain::image::ImageView;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::VisionError;

use super::scale::{enlarge_mask, resize};
use super::{HALO, Patch, grow};
use crate::clean::{Plane, row, whole};
use crate::lama_manga::INPUT_SIZE;
use crate::raster::area::Area;
use crate::raster::window::{grown, window_sums};

/// Margen mínimo alrededor de un área que se amplía. Si es mayor, es la cuarta parte de
/// su lado mayor.
const MIN_MARGIN: usize = 32;
/// Margen a cada lado de lo que rellena una ventana a la escala de la página.
const WINDOW_MARGIN: usize = 64;
/// Distancia a la que se compara la salida con los píxeles conservados, para corregir su
/// nivel.
const LEVEL_REACH: usize = 16;

/// Recorte cuadrado que recibe el modelo. Su esquina está en la página; si el lado no
/// cabe, lo que falta es un reflejo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) left: usize,
    pub(crate) top: usize,
    pub(crate) side: usize,
}

/// Ventanas de un área que ocupa `occupied` y lo que rellena cada una.
pub(crate) fn windows(occupied: Area, (width, height): (usize, usize)) -> Vec<(Window, Area)> {
    let longest = occupied.width().max(occupied.height());
    let side = longest + 2 * MIN_MARGIN.max(longest.div_ceil(4));
    if side <= INPUT_SIZE {
        let start = |start: usize, end: usize, limit: usize| {
            let centered = (start + end).saturating_sub(side) / 2;
            centered.min(limit.saturating_sub(side))
        };
        let window = Window {
            left: start(occupied.left, occupied.right, width),
            top: start(occupied.top, occupied.bottom, height),
            side,
        };
        return vec![(window, occupied)];
    }
    let columns = split(occupied.left..occupied.right, width);
    let rows = split(occupied.top..occupied.bottom, height);
    let cell = |(top, y): &(usize, Range<usize>), (left, x): &(usize, Range<usize>)| {
        let window = Window {
            left: *left,
            top: *top,
            side: INPUT_SIZE,
        };
        let filled = Area {
            left: x.start,
            top: y.start,
            right: x.end,
            bottom: y.end,
        };
        (window, filled)
    };
    let cells = rows
        .iter()
        .flat_map(|y| columns.iter().map(move |x| cell(y, x)));
    cells.collect()
}

/// Reparte un lado del área entre ventanas: dónde empieza cada una y lo que rellena, que
/// son los píxeles que en ella quedan más lejos del borde.
fn split(area: Range<usize>, limit: usize) -> Vec<(usize, Range<usize>)> {
    const STEP: usize = INPUT_SIZE - 2 * WINDOW_MARGIN;
    let count = area.len().div_ceil(STEP);
    let mut starts: Vec<_> = (0..count)
        .map(|i| {
            let start = if count == 1 {
                (area.start + area.end).saturating_sub(INPUT_SIZE) / 2
            } else {
                let offset = (area.len() - STEP) * i / (count - 1);
                (area.start + offset).saturating_sub(WINDOW_MARGIN)
            };
            start.min(limit.saturating_sub(INPUT_SIZE))
        })
        .collect();
    // Junto al borde de la página, dos pueden quedar en el mismo sitio.
    starts.dedup();
    let mut from = area.start;
    let ends = starts.iter().skip(1).zip(&starts);
    let ends: Vec<_> = ends
        .map(|(next, start)| (start + next + INPUT_SIZE).div_ceil(2))
        .chain([area.end])
        .collect();
    let ranges = ends.into_iter().map(|end| {
        let range = from..end;
        from = end;
        range
    });
    starts.into_iter().zip(ranges).collect()
}

/// Rellena en `patch` los píxeles del área. `run` recibe las dos entradas del modelo y
/// devuelve su salida.
pub(super) fn fill(
    image: &ImageView<'_>,
    area: Plane<'_>,
    text: Plane<'_>,
    patch: &mut Patch,
    mut run: impl FnMut(&[f32], &[f32]) -> Result<Vec<f32>, VisionError>,
) -> Result<(), VisionError> {
    let size = image.size();
    let size = (size.width() as usize, size.height() as usize);
    for (window, filled) in windows(patch.area, size) {
        let mut points = area.points(filled).peekable();
        if points.peek().is_none() {
            continue;
        }
        let crop = Crop::new(image, area, text, window);
        let (pixels, mask) = crop.inputs();
        let output = run(&pixels, &mask)?;
        if !output.iter().all(|value| value.is_finite()) {
            return Err(VisionError::Inference(AdapterFailure::InvalidData));
        }
        let planes = crop.restore(&output);
        patch.fill(points, |x, y, channel| {
            planes[channel][(y - window.top) * window.side + x - window.left]
        });
    }
    Ok(())
}

/// Píxeles de una ventana, a la escala de la página.
struct Crop {
    side: usize,
    channels: Vec<Vec<u8>>,
    /// Lo que no ve el modelo: el área y las letras de cualquier texto.
    hole: Vec<bool>,
}

impl Crop {
    fn new(image: &ImageView<'_>, area: Plane<'_>, text: Plane<'_>, window: Window) -> Self {
        let Window { left, top, side } = window;
        let page = whole(image.size());
        let inside = Area {
            left,
            top,
            right: (left + side).min(page.right),
            bottom: (top + side).min(page.bottom),
        };
        let around = grow(inside, HALO, page);
        let letters = grown(
            text.within(around),
            (around.width(), around.height()),
            HALO.into(),
        );
        let letters = (inside.top..inside.bottom).flat_map(|y| &letters[row(around, y, inside)]);
        let own = area.within(inside);
        let hidden: Vec<_> = letters
            .zip(own)
            .map(|(letter, own)| *letter || own)
            .collect();

        // Por cada píxel de la ventana, el suyo de `inside`.
        let source = (0..side * side).map(|i| {
            let x = reflected(i % side, inside.width());
            let y = reflected(i / side, inside.height());
            (x, y)
        });
        let source: Vec<_> = source.collect();
        let hole = source.iter().map(|(x, y)| hidden[y * inside.width() + x]);
        let count = image.format().channels();
        let index = |(x, y): &(usize, usize)| ((top + y) * page.width() + left + x) * count;
        let channels = (0..count).map(|channel| {
            let pixels = source.iter().map(index);
            pixels.map(|i| image.data()[i + channel]).collect()
        });
        Self {
            side,
            channels: channels.collect(),
            hole: hole.collect(),
        }
    }

    /// Las dos entradas del modelo. Una página gris repite su canal.
    fn inputs(&self) -> (Vec<f32>, Vec<f32>) {
        let hole = enlarge_mask(&self.hole, self.side, INPUT_SIZE);
        let mut pixels = Vec::with_capacity(3 * hole.len());
        for channel in &self.channels {
            let plane: Vec<_> = channel.iter().map(|&l| f32::from(l) / 255.0).collect();
            let plane = resize(&plane, self.side, INPUT_SIZE).into_iter().zip(&hole);
            pixels.extend(plane.map(
                |(value, &hole)| {
                    if hole { 0.0 } else { value.clamp(0.0, 1.0) }
                },
            ));
        }
        if self.channels.len() == 1 {
            pixels = pixels.repeat(3);
        }
        let mask = hole.iter().map(|&hole| f32::from(u8::from(hole)));
        (pixels, mask.collect())
    }

    /// Lleva la salida del modelo a la escala y al nivel de la página. Da un plano por
    /// canal.
    fn restore(&self, output: &[f32]) -> Vec<Vec<u8>> {
        const AREA: usize = INPUT_SIZE * INPUT_SIZE;
        let is_gray = self.channels.len() == 1;
        let channels = self.channels.iter().enumerate();
        let channels = channels.map(|(channel, original)| {
            let plane: Vec<f32> = if is_gray {
                let sum = |i: usize| output[i] + output[AREA + i] + output[2 * AREA + i];
                (0..AREA).map(|i| sum(i) / 3.0).collect()
            } else {
                output[channel * AREA..][..AREA].to_vec()
            };
            self.level(&resize(&plane, INPUT_SIZE, self.side), original)
        });
        channels.collect()
    }

    /// Suma a cada píxel la diferencia media entre el original y la salida en los píxeles
    /// conservados que tiene cerca. Sin ninguno, no cambia.
    fn level(&self, output: &[f32], original: &[u8]) -> Vec<u8> {
        let output: Vec<_> = output.iter().map(|value| value * 255.0).collect();
        let size = (self.side, self.side);
        let mut leveled = output.clone();
        let mut add = |levels: &dyn Fn(usize) -> u8, sign: f32| {
            let kept = |i: usize| (!self.hole[i]).then(|| levels(i));
            window_sums(size, LEVEL_REACH, kept, |i, sum, count| {
                if count > 0 {
                    leveled[i] += sign * (sum as f32 / count as f32);
                }
            });
        };
        add(&|i| original[i], 1.0);
        add(&|i| output[i].round() as u8, -1.0);
        leveled
            .into_iter()
            .map(|level| level.round() as u8)
            .collect()
    }
}

/// Píxel que se ve en la posición `index` al reflejar un lado de `length` píxeles.
fn reflected(index: usize, length: usize) -> usize {
    let period = (2 * (length - 1)).max(1);
    let index = index % period;
    index.min(period - index)
}
