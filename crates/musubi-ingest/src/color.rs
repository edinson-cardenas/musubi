//! Color y profundidad de una página: perfil ICC, transparencia y paso a
//! 8 bits.
//!
//! Todo se calcula por filas en 16 bits. Así un PNG de 16 bits se convierte
//! antes de perder precisión y la memoria intermedia es la de una fila.

use std::sync::Arc;

use moxcms::{
    ColorProfile, DataColorSpace, Layout, RenderingIntent, ToneReprCurve, Transform16BitExecutor,
    TransformOptions,
};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{PageFailure, ProfileOutcome};

const HEADER_BYTES: usize = 128;
const TAG_COUNT_BYTES: usize = 4;
const TAG_ENTRY_BYTES: usize = 12;
/// Un perfil real tiene entre 10 y 30 etiquetas.
const MAX_TAGS: usize = 100;

/// Etiquetas que intervienen en la conversión: colorantes, curvas y tablas
/// hacia el espacio de conexión.
const CONVERSION_TAGS: [&[u8; 4]; 10] = [
    b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC", b"kTRC", b"A2B0", b"A2B1", b"A2B2",
];

/// Canales de color de la página, sin contar la transparencia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channels {
    Gray,
    Rgb,
}

impl Channels {
    pub(crate) const fn count(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
        }
    }
}

/// Perfil ICC tal como lo trae el archivo.
pub(crate) enum Icc {
    Absent,
    /// El contenedor lo declara, pero no se puede extraer o supera el límite.
    Unusable,
    Embedded(Vec<u8>),
}

/// Convierte filas a 8 bits en gris o sRGB, sin transparencia.
pub(crate) struct RowConverter {
    channels: Channels,
    has_alpha: bool,
    transform: Option<Arc<Transform16BitExecutor>>,
    /// Ningún píxel cargado hasta ahora tenía color antes de convertirlo.
    is_source_neutral: bool,
    color: Vec<u16>,
    alpha: Vec<u16>,
    converted: Vec<u16>,
}

impl RowConverter {
    pub(crate) fn new(channels: Channels, has_alpha: bool, icc: Icc) -> (Self, ProfileOutcome) {
        let (transform, outcome) = match icc {
            Icc::Absent => (None, ProfileOutcome::None),
            Icc::Unusable => (None, ProfileOutcome::Damaged),
            Icc::Embedded(profile) => match transform(profile, channels) {
                Some(transform) => (Some(transform), ProfileOutcome::Converted),
                None => (None, ProfileOutcome::Damaged),
            },
        };
        let converter = Self {
            channels,
            has_alpha,
            transform,
            is_source_neutral: true,
            color: Vec::new(),
            alpha: Vec::new(),
            converted: Vec::new(),
        };
        (converter, outcome)
    }

    /// Niveles que pueden separarse los canales de un píxel gris ya convertido.
    ///
    /// El perfil convierte cada canal por separado: aunque no tiña los grises,
    /// el redondeo puede dejarlos a un nivel. Solo se admite si toda la página
    /// era neutra antes de convertirla.
    pub(crate) fn gray_tolerance(&self) -> u8 {
        u8::from(self.transform.is_some() && self.is_source_neutral)
    }

    /// Muestras por píxel de las filas de entrada.
    fn source_samples(&self) -> usize {
        self.channels.count() + usize::from(self.has_alpha)
    }

    /// Convierte una fila de muestras de 8 bits. `output` mide
    /// [`Channels::count`] bytes por píxel.
    pub(crate) fn convert8(&mut self, row: &[u8], output: &mut [u8]) -> Result<(), PageFailure> {
        self.load(row.iter().map(|&sample| u16::from(sample) * 257));
        self.store(output)
    }

    /// Como [`Self::convert8`], con muestras de 16 bits en big endian.
    pub(crate) fn convert16(&mut self, row: &[u8], output: &mut [u8]) -> Result<(), PageFailure> {
        let (samples, _) = row.as_chunks::<2>();
        self.load(samples.iter().map(|&sample| u16::from_be_bytes(sample)));
        self.store(output)
    }

    /// Convierte una imagen de 8 bits sobre su propio búfer.
    pub(crate) fn convert_in_place(
        &mut self,
        data: &mut Vec<u8>,
        width: usize,
    ) -> Result<(), PageFailure> {
        if self.transform.is_none() && !self.has_alpha {
            return Ok(());
        }
        let source_row = width * self.source_samples();
        let output_row = width * self.channels.count();
        let rows = data.len() / source_row;
        for row in 0..rows {
            // La fila de salida nunca empieza después que la de entrada, que
            // ya está copiada cuando se escribe.
            let source = &data[row * source_row..][..source_row];
            self.load(source.iter().map(|&sample| u16::from(sample) * 257));
            self.store(&mut data[row * output_row..][..output_row])?;
        }
        data.truncate(rows * output_row);
        Ok(())
    }

    /// Separa el color de la transparencia de una fila.
    fn load(&mut self, samples: impl Iterator<Item = u16>) {
        self.color.clear();
        self.alpha.clear();
        if !self.has_alpha {
            self.color.extend(samples);
            return;
        }
        let alpha_at = self.channels.count();
        for (index, sample) in samples.enumerate() {
            if index % (alpha_at + 1) == alpha_at {
                self.alpha.push(sample);
            } else {
                self.color.push(sample);
            }
        }
    }

    /// Convierte el color cargado, lo compone sobre blanco y lo redondea.
    fn store(&mut self, output: &mut [u8]) -> Result<(), PageFailure> {
        let color = match &self.transform {
            None => &mut self.color,
            Some(transform) => {
                let (pixels, _) = self.color.as_chunks::<3>();
                self.is_source_neutral &= pixels
                    .iter()
                    .all(|[red, green, blue]| red == green && green == blue);
                self.converted.resize(self.color.len(), 0);
                transform
                    .transform(&self.color, &mut self.converted)
                    .map_err(|_| PageFailure::Damaged(AdapterFailure::Runtime))?;
                &mut self.converted
            }
        };
        if self.has_alpha {
            for (pixel, &alpha) in color
                .chunks_exact_mut(self.channels.count())
                .zip(&self.alpha)
            {
                for sample in pixel {
                    *sample = over_white(*sample, alpha);
                }
            }
        }
        for (output, &sample) in output.iter_mut().zip(&*color) {
            *output = to_8_bits(sample);
        }
        Ok(())
    }
}

fn over_white(sample: u16, alpha: u16) -> u16 {
    const WHITE: u64 = u16::MAX as u64;
    let alpha = u64::from(alpha);
    ((u64::from(sample) * alpha + WHITE * (WHITE - alpha) + WHITE / 2) / WHITE) as u16
}

fn to_8_bits(sample: u16) -> u8 {
    ((u32::from(sample) + 128) / 257) as u8
}

/// Conversión del perfil a sRGB, o a gris con la curva de sRGB. `None` si el
/// perfil no se puede usar o no corresponde a los canales de la página.
fn transform(profile: Vec<u8>, channels: Channels) -> Option<Arc<Transform16BitExecutor>> {
    let source = ColorProfile::new_from_slice(&keep_conversion_tags(profile)?).ok()?;
    let mut target = ColorProfile::new_srgb();
    // `moxcms` 0.8.2 da por iguales las tres curvas de un perfil cuando solo lo
    // son dos seguidas, y aplica la del rojo a todos los canales. Lo evita si
    // las del destino no son idénticas; la diferencia no llega al resultado.
    if (source.red_trc != source.green_trc || source.green_trc != source.blue_trc)
        && let Some(ToneReprCurve::Parametric(parameters)) = &mut target.green_trc
    {
        for parameter in parameters {
            *parameter = parameter.next_up();
        }
    }
    let layout = match channels {
        Channels::Rgb => Layout::Rgb,
        Channels::Gray => {
            target.color_space = DataColorSpace::Gray;
            target.gray_trc = target.red_trc.clone();
            Layout::Gray
        }
    };
    if source.color_space != target.color_space {
        return None;
    }
    // Un perfil con tablas puede traer solo las colorimétricas.
    [
        RenderingIntent::Perceptual,
        RenderingIntent::RelativeColorimetric,
    ]
    .into_iter()
    .find_map(|rendering_intent| {
        let options = TransformOptions {
            rendering_intent,
            prefer_fixed_point: false,
            ..TransformOptions::default()
        };
        source
            .create_transform_16bit(layout, &target, layout, options)
            .ok()
    })
}

/// Anula las etiquetas que no intervienen en la conversión y las repetidas.
///
/// `moxcms` copia todos los textos del perfil, y varios registros pueden
/// apuntar a los mismos bytes: uno de 4 MiB bastaría para agotar la memoria.
/// Además, un texto mal formado no impide convertir el color.
fn keep_conversion_tags(mut profile: Vec<u8>) -> Option<Vec<u8>> {
    let declared = usize::try_from(u32::from_be_bytes(*profile.first_chunk()?)).ok()?;
    if declared > profile.len() || profile.get(36..40)? != b"acsp" {
        return None;
    }
    profile.truncate(declared);

    let (count, tags) = profile
        .get_mut(HEADER_BYTES..)?
        .split_first_chunk_mut::<TAG_COUNT_BYTES>()?;
    let count = usize::try_from(u32::from_be_bytes(*count)).ok()?;
    if count > MAX_TAGS {
        return None;
    }
    let mut kept = Vec::with_capacity(CONVERSION_TAGS.len());
    let (entries, _) = tags
        .get_mut(..count * TAG_ENTRY_BYTES)?
        .as_chunks_mut::<TAG_ENTRY_BYTES>();
    for entry in entries {
        let signature = entry.first_chunk_mut::<4>()?;
        if CONVERSION_TAGS.contains(&&*signature) && !kept.contains(signature) {
            kept.push(*signature);
        } else {
            *signature = [0; 4];
        }
    }
    Some(profile)
}
