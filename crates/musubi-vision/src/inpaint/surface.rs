//! Fondos que se rellenan sin modelo: un color o un degradado lineal.

use musubi_domain::image::ImageView;

use super::TOLERANCE;
use crate::raster::area::Area;

/// Píxeles que necesita el anillo para decidir algo. Con menos, unos pocos del hueco entre
/// dos puntos de una trama pasarían por un fondo plano.
const MIN_RING: usize = 32;

/// Parte del anillo con la que se ajusta el degradado, en porcentaje: la que menos se
/// aparta de él.
const FITTED: usize = 75;
/// Ajustes como mucho. Suele repetirse antes de llegar.
const ROUNDS: usize = 20;
/// Lo que puede crecer el ruido del anillo, al cuadrado, en una esquina del área. Sin
/// fondo a los dos lados, la pendiente no se sabe.
const MAX_LEVERAGE: f64 = 0.1;

/// Nivel de un canal en cada píxel de la página.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Surface {
    center: (f64, f64),
    level: f64,
    slope: (f64, f64),
}

impl Surface {
    const ZERO: Self = Self {
        center: (0.0, 0.0),
        level: 0.0,
        slope: (0.0, 0.0),
    };

    fn exact(&self, x: u32, y: u32) -> f64 {
        let (x, y) = (f64::from(x) - self.center.0, f64::from(y) - self.center.1);
        self.level + self.slope.0 * x + self.slope.1 * y
    }

    /// `as` lo limita a 0..=255.
    pub(super) fn at(&self, x: u32, y: u32) -> u8 {
        self.exact(x, y).round() as u8
    }
}

/// Fondo de cada canal: el color dominante del anillo o, si no es uniforme, su
/// degradado. `None` si en algún canal no lo es más de `percent` % con ninguno de los dos,
/// o si el anillo no llega a [`MIN_RING`] píxeles.
pub(super) fn surfaces(
    image: &ImageView<'_>,
    ring: &[(u32, u32)],
    area: Area,
    percent: u8,
) -> Option<Vec<Surface>> {
    if ring.len() < MIN_RING {
        return None;
    }
    let (width, channels) = (image.size().width() as usize, image.format().channels());
    let pixel = |&(x, y): &(u32, u32)| (y as usize * width + x as usize) * channels;
    let levels: Vec<Vec<u8>> = (0..channels)
        .map(|channel| {
            let samples = ring.iter().map(pixel);
            samples.map(|i| image.data()[i + channel]).collect()
        })
        .collect();
    let each = |find: &dyn Fn(&[u8]) -> Option<Surface>| {
        let surfaces = levels.iter().map(|levels| {
            let found = find(levels)?;
            uniform(ring, levels, found, percent)
        });
        surfaces.collect::<Option<Vec<_>>>()
    };
    each(&|_| Some(Surface::ZERO)).or_else(|| each(&|levels| gradient(ring, levels, area)))
}

/// Lo que queda del anillo al restarle `surface` es uniforme: `surface` más lo que queda.
/// `None` si no lo es.
///
/// El resto dominante es la mediana del grupo de restos parecidos que más se repite. Una
/// trama de dos niveles tiene uno de ellos, no su media.
fn uniform(ring: &[(u32, u32)], levels: &[u8], surface: Surface, percent: u8) -> Option<Surface> {
    const ZERO: usize = 255;
    let mut counts = [0_usize; 2 * ZERO + 1];
    for (&(x, y), &level) in ring.iter().zip(levels) {
        counts[ZERO + usize::from(level) - usize::from(surface.at(x, y))] += 1;
    }
    let near = |rest: usize| {
        let tolerance = usize::from(TOLERANCE);
        rest.saturating_sub(tolerance)..=(rest + tolerance).min(2 * ZERO)
    };
    let count = |rest: usize| counts[near(rest)].iter().sum::<usize>();
    let peak = (0..counts.len()).max_by_key(|&rest| count(rest))?;
    let half = count(peak).div_ceil(2).max(1);
    let mut seen = 0;
    let dominant = near(peak).find(|&rest| {
        seen += counts[rest];
        seen >= half
    })?;
    let is_uniform = count(dominant) * 100 > ring.len() * usize::from(percent);
    is_uniform.then_some(Surface {
        level: surface.level + dominant as f64 - ZERO as f64,
        ..surface
    })
}

/// Plano ajustado al anillo sin contar los píxeles atípicos. Repite el ajuste con los que
/// menos se apartan del anterior hasta que son los mismos.
fn gradient(ring: &[(u32, u32)], levels: &[u8], area: Area) -> Option<Surface> {
    let mut surface = least_squares(ring, levels, area, |_| true)?;
    for _ in 0..ROUNDS {
        let pixels = ring.iter().zip(levels);
        let errors = pixels.map(|(&(x, y), &level)| surface.exact(x, y) - f64::from(level));
        let errors: Vec<_> = errors.map(|error| error.abs() as f32).collect();
        let last = (errors.len() - 1) * FITTED / 100;
        let limit = *errors
            .clone()
            .select_nth_unstable_by(last, f32::total_cmp)
            .1;
        let next = least_squares(ring, levels, area, |i| errors[i] <= limit)?;
        if next == surface {
            break;
        }
        surface = next;
    }
    least_squares(ring, levels, area, |i| {
        let (x, y) = ring[i];
        surface.at(x, y).abs_diff(levels[i]) <= TOLERANCE
    })
}

/// Plano de mínimos cuadrados de los píxeles que elige `keep`. `None` si no bastan para
/// conocer la pendiente en toda el área.
fn least_squares(
    ring: &[(u32, u32)],
    levels: &[u8],
    area: Area,
    keep: impl Fn(usize) -> bool,
) -> Option<Surface> {
    let kept = || (0..ring.len()).filter(|&i| keep(i));
    let point = |i: usize| (f64::from(ring[i].0), f64::from(ring[i].1));
    let (mut count, mut center, mut level) = (0.0, (0.0, 0.0), 0.0);
    for i in kept() {
        let (x, y) = point(i);
        count += 1.0;
        center = (center.0 + x, center.1 + y);
        level += f64::from(levels[i]);
    }
    let (center, level) = ((center.0 / count, center.1 / count), level / count);

    let (mut xx, mut xy, mut yy, mut xz, mut yz) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for i in kept() {
        let (x, y) = point(i);
        let (x, y, z) = (x - center.0, y - center.1, f64::from(levels[i]) - level);
        xx += x * x;
        xy += x * y;
        yy += y * y;
        xz += x * z;
        yz += y * z;
    }
    let determinant = xx * yy - xy * xy;
    let leverage = |x: usize, y: usize| {
        let (x, y) = (x as f64 - center.0, y as f64 - center.1);
        1.0 / count + (yy * x * x - 2.0 * xy * x * y + xx * y * y) / determinant
    };
    // Con todos en línea es 0, o casi y de cualquier signo. Sin píxeles no es un número.
    let is_known = determinant > 0.0
        && [(area.left, area.top), (area.right, area.bottom)]
            .into_iter()
            .chain([(area.right, area.top), (area.left, area.bottom)])
            .all(|(x, y)| leverage(x, y) <= MAX_LEVERAGE);
    is_known.then(|| Surface {
        center,
        level,
        slope: (
            (yy * xz - xy * yz) / determinant,
            (xx * yz - xy * xz) / determinant,
        ),
    })
}
