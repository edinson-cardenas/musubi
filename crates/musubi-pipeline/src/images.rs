//! Imágenes de trabajo que piden las etapas (§5, §6.3).
//!
//! Los ejecutores no acceden al proyecto: reciben la imagen decodificada de una
//! página con [`crate::StageInput::page_image`]. Se decodifica solo si alguna la
//! pide y se comparte entre las unidades de la página, que pueden ser una por
//! región.
//!
//! **Memoria.** Se conservan como mucho [`pages_in_flight`] imágenes, cada una
//! de hasta 128 MiB decodificada. Mientras se decodifica, cada hilo tiene además
//! su PNG, de hasta 257 MiB. Con los límites por defecto, dos páginas y dos
//! hilos, son 770 MiB como mucho si cada unidad pide solo sus páginas y no
//! retiene más de una. Es el máximo de estas imágenes, no el de la ejecución: a
//! él se suma lo que use cada etapa:
//!
//! * El modelo y las copias reducidas de la página en la detección, y los planos de
//!   la máscara de texto (`musubi_vision::detector` y `musubi_vision::text_mask`).
//! * Hasta unos 285 MiB de planos por cada tarea de `bubble_seg`
//!   (`musubi_vision::bubble`), más la máscara de texto que lee, de un byte por
//!   píxel: hasta 128 MiB si el editor pintó una del tamaño de la página.
//! * Unos 91 MiB por cada tarea de `panels_order` (`musubi_vision::panels`).
//! * Unos 92 MiB por cada tarea de `classify` (`musubi_vision::classify`), más las dos
//!   máscaras que lee: hasta 128 MiB cada una, como la de `bubble_seg`.
//! * En `clean`, el arte, que ocupa lo mismo que la imagen, y su PNG, que se guarda dos
//!   veces al publicarlo; tres máscaras de un byte por píxel de la página, con lo
//!   protegido, lo protegido también de los parches y las letras; las dos de la región que
//!   se limpia, como las de `classify`; dos bytes por píxel del recorte en el que su texto
//!   puede tocar el globo; y lo que use el relleno. No se retienen más máscaras, tenga la
//!   página las regiones que tenga. Los parches se leen también de uno en uno: la máscara y
//!   la pintura de cada uno, con su PNG, y al menos dos bytes por píxel de la máscara para
//!   recortarla, más otra máscara de la página si falló algún relleno. Sus unidades van de
//!   una en una.
//! * Unos 480 MiB de los modelos de `ocr`, cargados mientras dure el lector, y unos
//!   4 MiB por lectura (`musubi_vision::MangaOcr`). Sus unidades van de una en una.
//!
//! También se conservan las detecciones de esas páginas, de unos 100 KiB como mucho.
//!
//! [`pages_in_flight`]: crate::ConcurrencyLimits::pages_in_flight

use std::io::Cursor;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use musubi_domain::{AssetRef, OwnedImage, Page, PixelFormat, PixelSize};
use musubi_store::{AssetReader, StoreError};
use png::{BitDepth, ColorType, Decoder, Transformations};

use crate::detections::PageDetections;
use crate::error::PageImageFailure;
use crate::page_image::{MAX_PNG_BYTES, check_header};

/// Motivo por el que una etapa no puede usar la imagen de su página.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WorkImageFailure {
    #[error("no se pudo leer")]
    Unreadable,
    #[error("está dañada")]
    Damaged,
    #[error(transparent)]
    Rejected(#[from] PageImageFailure),
    /// La ingesta solo guarda grises y RGB de 8 bits sin transparencia. Un
    /// proyecto anterior a ella puede conservar otro formato.
    #[error("no está en grises ni en RGB de 8 bits sin transparencia")]
    UnsupportedFormat,
}

type Decoded = Result<Arc<OwnedImage>, WorkImageFailure>;

/// Una página pedida. Si la piden dos hilos, uno la decodifica y el otro espera.
struct Slot {
    source: AssetRef,
    size: PixelSize,
    image: OnceLock<Decoded>,
}

/// Lector de las imágenes de una ejecución. Mantiene el bloqueo compartido de
/// [`AssetReader`], así que se suelta al terminar.
pub(crate) struct PageImages {
    reader: AssetReader,
    capacity: usize,
    /// De la menos a la más reciente.
    slots: Mutex<Vec<Arc<Slot>>>,
    /// Detecciones que leen las regiones de cada página, en el mismo orden.
    detections: Mutex<Vec<(AssetRef, Arc<PageDetections>)>>,
}

impl PageImages {
    pub(crate) fn new(reader: AssetReader, capacity: NonZeroUsize) -> Self {
        Self {
            reader,
            capacity: capacity.get(),
            slots: Mutex::new(Vec::new()),
            detections: Mutex::new(Vec::new()),
        }
    }

    /// Imagen de trabajo de una página. Un fallo también se recuerda mientras la
    /// página siga entre las recientes.
    pub(crate) fn get(&self, page: &Page) -> Decoded {
        let slot = self.slot(*page.source(), page.dimensions().work());
        slot.image
            .get_or_init(|| {
                let _span =
                    tracing::debug_span!("pipeline.page_image", page = %page.id()).entered();
                self.decode(&slot).map(Arc::new)
            })
            .clone()
    }

    /// No quedan unidades de la página en esta ronda: su imagen es la primera
    /// que se suelta. Sin esto podría soltarse la de otra a medio terminar.
    pub(crate) fn finished(&self, page: &Page) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = slots.iter().position(|slot| slot.source == *page.source()) {
            slots[..=index].rotate_right(1);
        }
    }

    /// Detecciones de una página, que se leen una vez para todas sus regiones. `read`
    /// las decodifica si no están entre las recientes. Un fallo no se recuerda.
    pub(crate) fn detections<E>(
        &self,
        asset: AssetRef,
        read: impl FnOnce() -> Result<PageDetections, E>,
    ) -> Result<Arc<PageDetections>, E> {
        // Se lee con el bloqueo, para que dos hilos no lo repitan: es un recurso pequeño.
        let mut recent = self
            .detections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let known = recent.iter().position(|(known, _)| *known == asset);
        let found = match known {
            Some(index) => recent.remove(index).1,
            None => {
                let _span = tracing::debug_span!("pipeline.detections").entered();
                Arc::new(read()?)
            }
        };
        if recent.len() >= self.capacity {
            recent.remove(0);
        }
        recent.push((asset, Arc::clone(&found)));
        Ok(found)
    }

    /// Lee otro recurso, sin recordarlo.
    pub(crate) fn read(&self, asset: &AssetRef, max_bytes: u64) -> Result<Vec<u8>, StoreError> {
        self.reader.read_within(asset, max_bytes)
    }

    fn slot(&self, source: AssetRef, size: PixelSize) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let known = slots
            .iter()
            .position(|slot| slot.source == source && slot.size == size);
        let slot = match known {
            Some(index) => slots.remove(index),
            None => {
                while slots.len() >= self.capacity {
                    // Soltar una que otra unidad usa no liberaría memoria.
                    let index = slots.iter().position(is_idle).unwrap_or(0);
                    slots.remove(index);
                }
                Arc::new(Slot {
                    source,
                    size,
                    image: OnceLock::new(),
                })
            }
        };
        slots.push(Arc::clone(&slot));
        slot
    }

    fn decode(&self, slot: &Slot) -> Result<OwnedImage, WorkImageFailure> {
        let png = self
            .reader
            .read_within(&slot.source, MAX_PNG_BYTES)
            .map_err(|error| match error {
                StoreError::AssetTooLarge { .. } => PageImageFailure::TooLarge.into(),
                StoreError::CorruptAsset => WorkImageFailure::Damaged,
                _ => WorkImageFailure::Unreadable,
            })?;
        check_header(&png, slot.size)?;
        decode_png(&png, slot.size)
    }
}

/// Ninguna unidad usa la imagen ni la espera.
fn is_idle(slot: &Arc<Slot>) -> bool {
    Arc::strong_count(slot) == 1
        && !matches!(slot.image.get(), Some(Ok(image)) if Arc::strong_count(image) > 1)
}

/// Decodifica un PNG cuya cabecera ya se comprobó, así que cabe en el límite de
/// una página.
pub(crate) fn decode_png(png: &[u8], size: PixelSize) -> Result<OwnedImage, WorkImageFailure> {
    let damaged = |_| WorkImageFailure::Damaged;
    let mut decoder = Decoder::new(Cursor::new(png));
    decoder.set_transformations(Transformations::IDENTITY);
    // No se usan, y comprimidos pueden ocupar mucho.
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().map_err(damaged)?;
    let info = reader.info();
    let format = match (info.color_type, info.bit_depth) {
        (ColorType::Grayscale, BitDepth::Eight) => PixelFormat::Gray8,
        (ColorType::Rgb, BitDepth::Eight) => PixelFormat::Rgb8,
        _ => return Err(WorkImageFailure::UnsupportedFormat),
    };
    if info.trns.is_some() || info.animation_control.is_some() {
        return Err(WorkImageFailure::UnsupportedFormat);
    }
    let length = reader
        .output_buffer_size()
        .ok_or(WorkImageFailure::Damaged)?;
    let mut pixels = vec![0; length];
    reader.next_frame(&mut pixels).map_err(damaged)?;
    // Un archivo cortado después de los píxeles también está dañado.
    reader.finish().map_err(damaged)?;
    OwnedImage::new(size, format, pixels).map_err(|_| WorkImageFailure::Damaged)
}

#[cfg(test)]
mod tests {
    use musubi_domain::{SourceLanguage, TargetLanguage};

    use super::*;
    use crate::{CancellationToken, ImportRequest, Orchestrator, PipelineConfig};

    /// Una página terminada cede su sitio antes que otra a medio terminar,
    /// aunque se haya usado después.
    #[test]
    fn a_finished_page_is_released_first() {
        let folder = tempfile::tempdir().unwrap();
        let input = folder.path().join("entrada");
        std::fs::create_dir(&input).unwrap();
        for page in 1..=3 {
            image::GrayImage::from_pixel(8, 8, image::Luma([page]))
                .save(input.join(format!("{page}.png")))
                .unwrap();
        }
        let request = ImportRequest {
            project: folder.path().join("cap01.musubi"),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let project = Orchestrator::new(PipelineConfig::default())
            .import_project(&request, &CancellationToken::new(), || {})
            .unwrap()
            .project;
        let pages = project.load().unwrap().0.pages;
        let [a, b, c] = [0, 1, 2].map(|index| &pages[index].page);
        let two = NonZeroUsize::new(2).unwrap();
        for finishes in [true, false] {
            let images = PageImages::new(project.asset_reader().unwrap(), two);
            // Una imagen que alguien retiene no se suelta.
            let first = Arc::downgrade(&images.get(a).unwrap());
            images.get(b).unwrap();
            if finishes {
                images.finished(b);
            }
            images.get(c).unwrap();
            assert_eq!(first.upgrade().is_some(), finishes);
        }
    }

    fn encoded(color: ColorType, depth: BitDepth, data: &[u8], transparent: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if color == ColorType::Indexed {
            encoder.set_palette(vec![0; 6]);
        }
        if transparent {
            encoder.set_trns(vec![0; 6]);
        }
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        bytes
    }

    fn decode(png: &[u8]) -> Result<OwnedImage, WorkImageFailure> {
        decode_png(png, PixelSize::new(2, 2).unwrap())
    }

    #[test]
    fn only_the_formats_of_the_ingest_are_decoded() {
        let gray = [1, 2, 3, 4];
        let image = decode(&encoded(
            ColorType::Grayscale,
            BitDepth::Eight,
            &gray,
            false,
        ))
        .unwrap();
        assert_eq!(image.format(), PixelFormat::Gray8);
        assert_eq!(image.into_data(), gray);
        let rgb: Vec<u8> = (0..12).collect();
        let image = decode(&encoded(ColorType::Rgb, BitDepth::Eight, &rgb, false)).unwrap();
        assert_eq!(image.format(), PixelFormat::Rgb8);
        assert_eq!(image.into_data(), rgb);
        for (color, depth, length, transparent) in [
            (ColorType::Rgb, BitDepth::Eight, 12, true),
            (ColorType::Rgba, BitDepth::Eight, 16, false),
            (ColorType::GrayscaleAlpha, BitDepth::Eight, 8, false),
            (ColorType::Grayscale, BitDepth::Sixteen, 8, false),
            (ColorType::Grayscale, BitDepth::One, 2, false),
            (ColorType::Indexed, BitDepth::Eight, 4, false),
        ] {
            let png = encoded(color, depth, &vec![0; length], transparent);
            assert_eq!(
                decode(&png),
                Err(WorkImageFailure::UnsupportedFormat),
                "{color:?} {depth:?}"
            );
        }
    }

    /// Un corte o un bit cambiado es un error. Como mucho, si está donde no
    /// importa, sale la imagen intacta: nunca otros píxeles.
    #[test]
    fn a_damaged_png_is_an_error() {
        let pixels = [9, 60, 120, 250];
        let good = encoded(ColorType::Grayscale, BitDepth::Eight, &pixels, false);
        for end in 0..good.len() {
            assert_eq!(
                decode(&good[..end]),
                Err(WorkImageFailure::Damaged),
                "{end}"
            );
        }
        for index in 0..good.len() {
            for bit in 0..8 {
                let mut damaged = good.clone();
                damaged[index] ^= 1 << bit;
                if let Ok(image) = decode(&damaged) {
                    assert_eq!(image.format(), PixelFormat::Gray8, "{index}, {bit}");
                    assert_eq!(image.into_data(), pixels, "{index}, {bit}");
                }
            }
        }
    }
}
