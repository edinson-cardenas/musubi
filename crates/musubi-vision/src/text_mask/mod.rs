//! Máscara de texto por umbral adaptativo (§6.4, D7).
//!
//! Trabaja solo con los píxeles de la caja y con enteros, así que da lo mismo en
//! todas las plataformas. El tiempo y la memoria son proporcionales al área de la
//! caja, que no pasa de [`MAX_TEXT_MASK_AREA`], con lados de hasta
//! [`MAX_PAGE_SIDE`].
//!
//! 1. **Fondo.** El nivel más común, con el borde de la caja contando tanto como
//!    el resto.
//! 2. **Polaridad.** La tinta es lo que se aparta del fondo hacia lo oscuro o
//!    hacia lo claro. Si hay de las dos, el texto lleva contorno o el fondo es
//!    complejo: la tinta es la que la otra encierra.
//! 3. **Umbral.** En cada píxel, el punto medio entre el nivel de la tinta y la
//!    media del fondo cercano, sin contar la tinta. Por eso el interior de un
//!    trazo ancho no queda hueco y un degradado no se toma por texto.
//! 4. **Trama.** Se quitan los puntos pequeños y macizos rodeados de otros
//!    iguales.
//! 5. **Dibujo.** Se quita el contorno del globo o la línea de viñeta que entra en
//!    la caja, con lo que hay detrás, si no puede ser una letra (véase [`outline`]).
//! 6. **Aptitud.** Es `Provisional` ante cualquier duda: letras con contorno, fondo
//!    complejo, trama, poco contraste, texto que solo se ve en un canal, tinta que
//!    llena la caja o que toca su borde, o tinta o fondo no uniformes. Lo que queda
//!    detrás de un trazo quitado no cuenta.
//!
//! La máscara contiene los trazos, sin dilatar y sin el contorno de las letras.

mod components;
mod flood;
mod outline;
mod window;

use musubi_domain::asset::{MaskExtent, MaskQuality};
use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::image::{ImageView, MaskBitmap, PixelFormat};
use musubi_domain::stages::vision::{InvalidVisionInput, MaskProposal, VisionError};

use crate::detector::MAX_PAGE_SIDE;
use components::{Pieces, remove_screentone};
use flood::{border, flood};
use outline::{Outline, find_outline};
use window::window_sums;

/// Versión del algoritmo de la máscara, con todas sus constantes. Sube si cambia
/// la máscara o la aptitud de alguna caja.
pub const TEXT_MASK_VERSION: &str = "1";

/// Área máxima de una caja, en píxeles. Por encima no hay máscara y el texto no se
/// limpia. Una página B5 a 300 ppp tiene unos 6,5 millones.
///
/// Acota la memoria: el peor caso medido, un trazo calado que ocupa casi toda la
/// caja, necesita 23 bytes por píxel, unos 350 MiB con el área máxima. Un texto
/// normal necesita 5, y 14 si hay que quitar un contorno. La forma de la caja apenas
/// influye, porque sus lados no pasan de [`MAX_PAGE_SIDE`].
pub const MAX_TEXT_MASK_AREA: u64 = 16_000_000;

/// Diferencia mínima entre la tinta y el fondo.
const MIN_CONTRAST: u8 = 48;
/// Por debajo de esta diferencia, la máscara es provisional.
const CLEAR_CONTRAST: u8 = 80;
/// Diferencia con el fondo cercano que admite un fondo uniforme.
const BACKGROUND_TOLERANCE: u8 = 24;
/// Parte uniforme del fondo que exige una máscara apta, en porcentaje. Es la del
/// relleno plano (§6.4).
const UNIFORM_BACKGROUND: usize = 92;
/// Parte de la tinta que puede estar en el interior de un trazo y tener otro
/// nivel, en porcentaje.
const MAX_UNEVEN_INK: usize = 4;
/// Parte de la caja que puede ocupar la tinta de una máscara apta, en porcentaje.
const MAX_INK: usize = 45;
/// Distancia a la que se mide el fondo de una letra con contorno.
const OUTLINE_RADIUS: usize = 3;

/// Máscara del texto de `bbox`, o `None` si no hay tinta que se distinga del
/// fondo o si la caja pasa de [`MAX_TEXT_MASK_AREA`] o de [`MAX_PAGE_SIDE`]. No
/// lleva confianza: nada la ha calibrado todavía.
pub(crate) fn text_mask(
    image: &ImageView<'_>,
    bbox: Rect,
) -> Result<Option<MaskProposal>, VisionError> {
    let page = image.size();
    let crop = crop(bbox, page).ok_or(VisionError::InvalidInput(
        InvalidVisionInput::BoxOutsideImage,
    ))?;
    let size = crop.size();
    let is_too_long = size.width().max(size.height()) > MAX_PAGE_SIDE;
    if is_too_long || size.pixel_count() > MAX_TEXT_MASK_AREA {
        tracing::warn!("caja demasiado grande para buscar su texto");
        return Ok(None);
    }
    let Some(found) = segment(image, crop) else {
        return Ok(None);
    };
    let mask = MaskBitmap::new(MaskExtent::Crop(crop), page, found.ink)
        .expect("la máscara tiene el tamaño del recorte y este cabe en la página");
    Ok(Some(MaskProposal {
        mask,
        quality: if found.doubtful {
            MaskQuality::Provisional
        } else {
            MaskQuality::Usable
        },
        confidence: None,
    }))
}

/// Píxeles de la página que la caja cubre, aunque sea en parte.
fn crop(bbox: Rect, page: PixelSize) -> Option<PixelRect> {
    // Los bordes, en `f64`, son exactos para cualquier página.
    let side = |start: f32, length: f32, limit: u32| {
        let (start, limit) = (f64::from(start), f64::from(limit));
        let end = (start + f64::from(length)).ceil().min(limit);
        let start = start.floor().max(0.0);
        (start < end).then_some((start as u32, (end - start) as u32))
    };
    let (x, width) = side(bbox.x(), bbox.width(), page.width())?;
    let (y, height) = side(bbox.y(), bbox.height(), page.height())?;
    PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).ok()?).ok()
}

struct Segmented {
    ink: Vec<bool>,
    doubtful: bool,
}

/// Usa la luminancia. Si el texto no se distingue en ella, como el amarillo sobre
/// blanco, prueba con cada canal y el resultado es dudoso.
fn segment(image: &ImageView<'_>, crop: PixelRect) -> Option<Segmented> {
    let luma = |pixel: &[u8]| match *pixel {
        [red, green, blue] => {
            let sum = 299 * u32::from(red) + 587 * u32::from(green) + 114 * u32::from(blue);
            ((sum + 500) / 1000) as u8
        }
        _ => pixel[0],
    };
    let size = (crop.size().width() as usize, crop.size().height() as usize);
    let found = segment_plane(plane(image, crop, luma), size);
    if found.is_some() || image.format() == PixelFormat::Gray8 {
        return found;
    }
    (0..3).find_map(|channel| {
        let found = segment_plane(plane(image, crop, |pixel| pixel[channel]), size)?;
        Some(Segmented {
            doubtful: true,
            ..found
        })
    })
}

fn plane(image: &ImageView<'_>, crop: PixelRect, level: impl Fn(&[u8]) -> u8) -> Vec<u8> {
    let channels = image.format().channels();
    let stride = image.size().width() as usize * channels;
    let left = crop.origin().x as usize * channels;
    let width = crop.size().width() as usize * channels;
    image
        .data()
        .chunks_exact(stride)
        .skip(crop.origin().y as usize)
        .take(crop.size().height() as usize)
        .flat_map(|row| row[left..left + width].chunks_exact(channels))
        .map(level)
        .collect()
}

fn segment_plane(mut levels: Vec<u8>, size: (usize, usize)) -> Option<Segmented> {
    let area = levels.len();
    let mut background = background_level(&levels, size);
    let is_dark = |level: u8| background.saturating_sub(level) >= MIN_CONTRAST;
    let is_light = |level: u8| level.saturating_sub(background) >= MIN_CONTRAST;
    let dark = levels.iter().filter(|&&level| is_dark(level)).count();
    let light = levels.iter().filter(|&&level| is_light(level)).count();

    // Menos que esto es suciedad.
    let min_ink = (area / 2000).max(4);
    let both = dark.min(light) >= min_ink && dark.min(light) * 8 >= dark.max(light);
    let light_ink = if both {
        let enclosed_dark = enclosed(&levels, size, is_light, is_dark);
        let enclosed_light = enclosed(&levels, size, is_dark, is_light);
        enclosed_light as u64 * dark as u64 > enclosed_dark as u64 * light as u64
    } else {
        light > dark
    };
    if dark.max(light) < min_ink {
        return None;
    }
    // A partir de aquí la tinta siempre es oscura.
    if light_ink {
        for level in &mut levels {
            *level = 255 - *level;
        }
        background = 255 - background;
    }

    let ink_level = darkest(&levels, background);
    let (mut ink, mut local) = threshold(&levels, size, background, ink_level, both);
    let mut pieces = Pieces::new(&ink, size.0);
    let dots = remove_screentone(&mut ink, &mut pieces, size.0);
    let outline = find_outline(&pieces, size);
    drop(pieces);
    let mut text_level = ink_level;
    if let Outline::Found(inside) = &outline {
        for (level, &inside) in levels.iter_mut().zip(inside) {
            if !inside {
                *level = background;
            }
        }
        // El trazo puede ser de otro color. El umbral del texto solo cambia sus
        // bordes: los del trazo quitado no son tinta.
        text_level = darkest(&levels, background);
        let (wide, near) = threshold(&levels, size, background, text_level, both);
        local = near;
        let previous = ink.clone();
        let is_text = |index: usize| (previous[index] && inside[index]).then_some(1);
        window_sums(size, 1, is_text, |index, _, count| {
            ink[index] = wide[index] && inside[index] && count > 0;
        });
    }
    if ink.iter().filter(|&&ink| ink).count() < min_ink {
        return None;
    }
    // Lo que hay al otro lado de un trazo quitado no cuenta.
    let is_text_side = |index: usize| match &outline {
        Outline::Found(inside) => inside[index],
        Outline::Absent | Outline::Unclear => true,
    };
    let doubtful = both
        || dots.iter().any(|&dot| is_text_side(dot as usize))
        || matches!(outline, Outline::Unclear)
        || background - text_level < CLEAR_CONTRAST
        || doubtful(&levels, &ink, &local, is_text_side, text_level, size);
    Some(Segmented { ink, doubtful })
}

/// Nivel más común.
fn background_level(levels: &[u8], (width, height): (usize, usize)) -> u8 {
    let margin = (width.min(height) / 16).max(1);
    let (mut all, mut border) = ([0_u64; 256], [0_u64; 256]);
    let mut border_total = 0_u64;
    for (y, row) in levels.chunks_exact(width).enumerate() {
        for (x, &level) in row.iter().enumerate() {
            all[usize::from(level)] += 1;
            if x < margin || y < margin || x + margin >= width || y + margin >= height {
                border[usize::from(level)] += 1;
                border_total += 1;
            }
        }
    }
    // El borde pesa lo mismo que toda la caja.
    let total = levels.len() as u64;
    let weight = |level: usize| all[level] * border_total + border[level] * total;
    let near = |level: usize| level.saturating_sub(12)..=(level + 12).min(255);
    let common = |level: usize| near(level).map(weight).sum::<u64>();
    let mut peak = 0;
    for level in 1..256 {
        if common(level) > common(peak) {
            peak = level;
        }
    }
    let moment: u128 = near(peak)
        .map(|level| u128::from(weight(level)) * level as u128)
        .sum();
    (moment / u128::from(common(peak))) as u8
}

/// Cuántos píxeles de `target` no se alcanzan desde el borde de la caja sin
/// cruzar `wall`.
fn enclosed(
    levels: &[u8],
    size: (usize, usize),
    wall: impl Fn(u8) -> bool,
    target: impl Fn(u8) -> bool,
) -> usize {
    let reached = flood(size, border(size), |index| !wall(levels[index]));
    let targets = levels.iter().zip(&reached);
    targets
        .filter(|&(&level, &reached)| target(level) && !reached)
        .count()
}

/// Primer cuartil de lo que es más oscuro que el fondo: los bordes suavizados de
/// los trazos no cuentan.
fn darkest(levels: &[u8], background: u8) -> u8 {
    let mut counts = [0_usize; 256];
    for &level in levels {
        counts[usize::from(level)] += 1;
    }
    let dark = &counts[..=usize::from(background.saturating_sub(MIN_CONTRAST))];
    let quarter = dark.iter().sum::<usize>().div_ceil(4);
    let mut seen = 0;
    let level = dark.iter().position(|count| {
        seen += count;
        seen >= quarter
    });
    level.unwrap_or(0) as u8
}

/// Tinta y nivel del fondo cercano a cada píxel.
fn threshold(
    levels: &[u8],
    size: (usize, usize),
    background: u8,
    ink_level: u8,
    outlined: bool,
) -> (Vec<bool>, Vec<u8>) {
    let radius = (size.0.min(size.1) / 4).clamp(8, 64);
    let middle = |background: u8| (u16::from(background) + u16::from(ink_level)).div_ceil(2) as u8;
    let global = middle(background);

    // Primera estimación, solo para no contar la tinta como fondo. Lo que no
    // destaca de su entorno es un degradado, salvo si es tan oscuro como la
    // tinta: entonces es el interior de un trazo ancho.
    let mut ink = vec![false; levels.len()];
    window_sums(
        size,
        radius,
        |i| Some(levels[i]),
        |i, sum, count| {
            let level = u64::from(levels[i]);
            let stands_out = (level + u64::from(MIN_CONTRAST / 2)) * count <= sum;
            let is_solid = levels[i] <= ink_level.saturating_add(MIN_CONTRAST / 2);
            ink[i] = levels[i] <= global && (stands_out || is_solid);
        },
    );
    // Los bordes suavizados tampoco son fondo.
    let mut near_ink = vec![false; levels.len()];
    let counted = |i: usize| ink[i].then_some(1);
    window_sums(size, 1, counted, |i, _, count| near_ink[i] = count > 0);

    // Junto a una letra con contorno, el fondo es el contorno.
    let radius = if outlined { OUTLINE_RADIUS } else { radius };
    let mut local = vec![background; levels.len()];
    let sample = |i: usize| (!near_ink[i]).then_some(levels[i]);
    window_sums(size, radius, sample, |i, sum, count| {
        if let Some(mean) = sum.checked_div(count) {
            local[i] = mean as u8;
        }
    });
    let ink = levels
        .iter()
        .zip(&local)
        .map(|(&level, &local)| level <= middle(local))
        .collect();
    (ink, local)
}

/// La tinta llena la caja o no es de un solo nivel, o el fondo no es uniforme.
fn doubtful(
    levels: &[u8],
    ink: &[bool],
    local: &[u8],
    is_text_side: impl Fn(usize) -> bool,
    ink_level: u8,
    size: (usize, usize),
) -> bool {
    let (mut area, mut total) = (0, 0);
    let (mut plain, mut uniform) = (0, 0);
    let counted = |i: usize| (ink[i] || !is_text_side(i)).then_some(1);
    // A dos píxeles de un trazo ya no llega su suavizado.
    window_sums(size, 2, counted, |i, _, count| {
        area += usize::from(is_text_side(i));
        total += usize::from(ink[i]);
        if count == 0 {
            plain += 1;
            uniform += usize::from(levels[i].abs_diff(local[i]) <= BACKGROUND_TOLERANCE);
        }
    });
    // Un dibujo gris junto al texto también es más oscuro que el fondo.
    let mut uneven = 0;
    let counted = |i: usize| ink[i].then_some(1);
    window_sums(size, 1, counted, |i, _, count| {
        uneven += usize::from(count == 9 && levels[i].abs_diff(ink_level) > MIN_CONTRAST);
    });
    100 * total > MAX_INK * area
        || 100 * uniform < UNIFORM_BACKGROUND * plain
        || 100 * uneven > MAX_UNEVEN_INK * total
}
