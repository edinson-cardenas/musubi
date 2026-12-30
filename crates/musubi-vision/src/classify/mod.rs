//! Tipo de cada región con heurísticas locales (§6.4).
//!
//! 1. **Contenedor.** El contorno del globo o del recuadro decide entre diálogo,
//!    pensamiento y narración (véase [`shape`]). Un grito es diálogo.
//! 2. **Trazo.** Sin contenedor, deciden el grosor, el tamaño y la inclinación de las letras
//!    (véase [`ink`]).
//! 3. **Duda sobre la limpieza.** Un tipo que se limpia solo se propone sin duda si el
//!    detector vio el texto en un globo, sin contradecirse, y hay un contorno que lo
//!    confirma. Un cartel también es un rectángulo con texto: fuera de un globo siempre hay
//!    duda. Dudar entre dos tipos que se limpian solo baja la confianza.
//!
//! Una máscara `Provisional` vale menos que una `Usable`, y sin máscara hay duda.
//!
//! **Confianza.** Los valores son orientativos y están sin calibrar: ordenan los casos de
//! más a menos claros. S3.6 los calibra con páginas reales, igual que los umbrales, que se
//! ajustaron con dibujos.

mod ink;
mod shape;

use musubi_domain::asset::MaskQuality;
use musubi_domain::geometry::PixelRect;
use musubi_domain::image::ImageView;
use musubi_domain::region::RegionKind;
use musubi_domain::stages::vision::{
    ClassifyInput, DetectionClass, InvalidVisionInput, KindProposal, RegionClassifier, VisionError,
};
use musubi_domain::tracked::Confidence;

use crate::detector::{MAX_PAGE_SIDE, check_format, check_mask};
use crate::raster::{background_level, crop, luma, plane};
use ink::Ink;
use shape::Shape;

/// Versión del algoritmo, con todas sus constantes. Sube si cambia el tipo, la confianza o
/// la duda de alguna región.
pub const CLASSIFY_VERSION: &str = "1";

/// Parte de su rectángulo que ocupa un recuadro, en porcentaje. Un óvalo ocupa el 79 %; las
/// esquinas redondeadas bajan un recuadro hasta el 96 %.
const RECTANGLE: usize = 95;
/// Desde aquí, un globo casi rectangular: puede ser narración.
const NEAR_RECTANGLE: usize = 89;
/// Inclinación desde la que un recuadro parece un cartel en perspectiva, en milésimas: unos
/// 3 grados.
const TILTED: usize = 50;
/// Niveles del fondo de un recuadro que no son ni papel ni negro, como los de un cartel
/// con trama.
const MIDTONE: std::ops::RangeInclusive<u8> = 80..=175;
/// Entrantes mínimos de una nube y de un grito. Un rabillo deja dos.
const CLOUD_NOTCHES: usize = 5;
const SHOUT_NOTCHES: usize = 4;
/// Parte de los entrantes, en porcentaje: hasta la primera son de una nube y desde la
/// segunda de un grito.
const CLOUD_FILL: usize = 30;
const SHOUT_FILL: usize = 36;

/// Grosor de trazo y tamaño de letra de una onomatopeya, en diezmilésimas del lado corto de
/// la página. En una página B5 a 300 ppp son 8 y 88 píxeles; un diálogo tiene unos 4 y 40.
const THICK_STROKE: usize = 45;
const LARGE_GLYPH: usize = 500;
/// Lo mismo para que no haya duda: 14 y 124 píxeles. Un monólogo con contorno blanco, que
/// forma parte de la máscara, llega a unos 12 de grosor.
const CLEAR_STROKE: usize = 80;
const CLEAR_GLYPH: usize = 700;
/// Inclinación de un texto que no es de un globo ni de narración, en milésimas: unos 10
/// grados.
const SLANTED: usize = 175;
/// Tinta desde la que un texto pequeño parece un rótulo grueso, en porcentaje.
const DENSE: usize = 45;

/// Confianzas de cada caso. Véase la nota del módulo.
const CLEAR: f32 = 0.85;
const RECTANGULAR: f32 = 0.75;
const SOUND: f32 = 0.7;
const SHOUT: f32 = 0.6;
const LIKELY: f32 = 0.5;
const CLOUD: f32 = 0.45;
const WEAK: f32 = 0.35;
const GUESS: f32 = 0.25;

/// Clasificador local sin modelo ni estado.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeuristicClassifier;

impl RegionClassifier for HeuristicClassifier {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        check_format(&input.image)?;
        let page = input.image.size();
        if page.width().max(page.height()) > MAX_PAGE_SIDE {
            return Err(VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge));
        }
        let outside = VisionError::InvalidInput(InvalidVisionInput::BoxOutsideImage);
        let Some(region) = crop(input.region_bbox, page) else {
            return Err(outside);
        };
        if input
            .container
            .is_some_and(|bbox| crop(bbox, page).is_none())
        {
            return Err(outside);
        }
        if let Some(mask) = input.text_mask {
            check_mask(mask, page)?;
        }
        if let Some(bubble) = input.bubble_mask {
            check_mask(bubble.mask, page)?;
        }
        let shape = input.bubble_mask.and_then(|bubble| Shape::new(bubble.mask));
        if shape.is_none() && input.container.is_none() {
            return Ok(without_container(input, region));
        }
        Ok(within_container(input, region, shape.as_ref()))
    }
}

fn proposal(kind: RegionKind, confidence: f32, has_cleaning_doubt: bool) -> KindProposal {
    KindProposal {
        kind,
        confidence: Confidence::new(confidence).expect("está entre 0 y 1"),
        has_cleaning_doubt,
    }
}

/// Texto con globo o recuadro: su contorno, su caja o ambos.
fn within_container(
    input: &ClassifyInput<'_>,
    region: PixelRect,
    shape: Option<&Shape>,
) -> KindProposal {
    let is_usable = input
        .bubble_mask
        .is_some_and(|bubble| bubble.quality == MaskQuality::Usable);
    let has_box = input.container.is_some();
    // Si el contorno confirma lo que dijo el detector.
    let is_confirmed = match input.detected {
        Some(detected) if detected.class == DetectionClass::TextBubble => {
            !detected.is_class_doubtful && shape.is_some() && (has_box || is_usable)
        }
        Some(detected) if detected.class == DetectionClass::TextFree => false,
        // Del editor: sin detección, hacen falta el globo y un contorno apto.
        _ => has_box && is_usable && shape.is_some(),
    };
    let Some(shape) = shape else {
        return proposal(RegionKind::DialogueBubble, WEAK, true);
    };

    let is_rectangle = shape.rectangle >= RECTANGLE;
    let is_free = input
        .detected
        .is_some_and(|detected| detected.class == DetectionClass::TextFree);
    let is_sign =
        is_rectangle && (shape.tilt >= TILTED || has_midtone_background(&input.image, region));
    if is_sign && is_free {
        return proposal(RegionKind::BackgroundText, LIKELY, true);
    }
    let (kind, confidence) = if is_rectangle {
        (RegionKind::NarrationBox, RECTANGULAR)
    } else if shape.notches >= CLOUD_NOTCHES && shape.notch_fill <= CLOUD_FILL {
        (RegionKind::ThoughtBubble, CLOUD)
    } else if shape.notches >= SHOUT_NOTCHES {
        // Entre la nube y el grito no se distingue: diálogo, con menos confianza.
        let is_shout = shape.notch_fill >= SHOUT_FILL;
        let confidence = if is_shout { SHOUT } else { WEAK };
        (RegionKind::DialogueBubble, confidence)
    } else if shape.rectangle >= NEAR_RECTANGLE {
        (RegionKind::DialogueBubble, LIKELY)
    } else {
        (RegionKind::DialogueBubble, CLEAR)
    };
    let has_doubt = !is_confirmed || is_sign;
    let confidence = match (has_doubt, is_usable) {
        (true, _) => confidence.min(WEAK),
        (false, false) => confidence.min(LIKELY),
        (false, true) => confidence,
    };
    proposal(kind, confidence, has_doubt)
}

/// Un recuadro gris no es papel ni un cuadro negro de narración.
fn has_midtone_background(image: &ImageView<'_>, region: PixelRect) -> bool {
    let size = region.size();
    if size.pixel_count() > ink::MAX_AREA {
        return true;
    }
    let size = (size.width() as usize, size.height() as usize);
    MIDTONE.contains(&background_level(&plane(image, region, luma), size))
}

/// Texto sin globo ni recuadro. Solo una onomatopeya grande o un texto inclinado protegen el
/// arte sin duda.
fn without_container(input: &ClassifyInput<'_>, region: PixelRect) -> KindProposal {
    let is_contradicted = input.detected.is_some_and(|detected| {
        detected.is_class_doubtful || detected.class == DetectionClass::TextBubble
    });
    let ink = input
        .text_mask
        .and_then(|mask| Ink::new(mask, region, input.image.size()));
    let Some(ink) = ink else {
        return if is_contradicted {
            proposal(RegionKind::DialogueBubble, GUESS, true)
        } else {
            proposal(RegionKind::SfxFloating, GUESS, true)
        };
    };
    let (is_thick, is_large) = (ink.stroke >= THICK_STROKE, ink.glyph >= LARGE_GLYPH);
    let is_clear = ink.stroke >= CLEAR_STROKE && ink.glyph >= CLEAR_GLYPH;
    let (kind, confidence, has_doubt) = if is_clear {
        (RegionKind::SfxFloating, SOUND, false)
    } else if is_thick || is_large {
        (RegionKind::SfxFloating, LIKELY, true)
    } else if is_contradicted {
        (RegionKind::DialogueBubble, WEAK, true)
    } else if ink.tilt >= SLANTED {
        (RegionKind::BackgroundText, LIKELY, false)
    } else if ink.density >= DENSE {
        (RegionKind::BackgroundText, WEAK, true)
    } else {
        // Un monólogo sobre el dibujo o un letrero.
        (RegionKind::NarrationBox, WEAK, true)
    };
    if is_contradicted {
        proposal(kind, confidence.min(WEAK), true)
    } else {
        proposal(kind, confidence, has_doubt)
    }
}
