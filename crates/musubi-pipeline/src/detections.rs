//! Recurso [`AssetRole::Detections`]: todas las cajas del detector en una
//! página, también las `bubble`, que no son regiones (§6.4).
//!
//! De él leen las etapas siguientes el globo que contiene un texto y la clase
//! con la que se detectó. Es un JSON con una sola forma posible para las mismas
//! cajas: orden fijo de claves y de cajas, y sin la versión del detector, que
//! está en la huella de la unidad. Así, repetir la detección con el mismo
//! resultado no invalida a quien lo lee (§5.1).
//!
//! El proyecto puede venir de otra persona: al leerlo se limitan su tamaño y el
//! número de cajas, y se comprueba que sean de la página.
//!
//! [`AssetRole::Detections`]: musubi_domain::AssetRole::Detections

use musubi_domain::stages::vision::{Detection, DetectionClass};
use musubi_domain::{Confidence, Fingerprint, PixelSize, Rect};
use musubi_store::FingerprintHasher;
use serde::{Deserialize, Serialize};

use crate::canonical::hash_rect;

const FORMAT_VERSION: u32 = 1;

/// Tamaño máximo del recurso. Hay que leerlo con este límite.
pub const MAX_DETECTIONS_BYTES: u64 = 1024 * 1024;

/// Cajas que admite una página. El modelo previsto propone como mucho 300.
pub const MAX_DETECTIONS: usize = 4096;

/// Por qué no se puede usar un recurso de detecciones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DetectionsError {
    #[error("supera el tamaño o el número de cajas admitidos")]
    TooLarge,
    #[error("no son detecciones de Musubi o están dañadas")]
    Malformed,
    #[error("las guardó una versión de Musubi con otro formato")]
    UnsupportedVersion,
    #[error("son de una página con otras dimensiones")]
    WrongPage,
    #[error("una caja sale de la página")]
    OutsidePage,
}

/// Cajas detectadas en una página, en orden de arriba abajo y de izquierda a
/// derecha.
#[derive(Debug, Clone, PartialEq)]
pub struct PageDetections {
    page: PixelSize,
    detections: Vec<Detection>,
}

impl PageDetections {
    /// `page` es el tamaño de la imagen de trabajo.
    pub fn new(page: PixelSize, mut detections: Vec<Detection>) -> Result<Self, DetectionsError> {
        if detections.len() > MAX_DETECTIONS {
            return Err(DetectionsError::TooLarge);
        }
        if !detections.iter().all(|found| fits(found.bbox, page)) {
            return Err(DetectionsError::OutsidePage);
        }
        let position = |found: &Detection| {
            let bbox = found.bbox;
            [bbox.y(), bbox.x(), bbox.height(), bbox.width()]
        };
        detections.sort_by(|a, b| {
            position(a)
                .iter()
                .zip(position(b))
                .map(|(a, b)| a.total_cmp(&b))
                .find(|order| order.is_ne())
                .unwrap_or_else(|| a.class.cmp(&b.class))
                .then_with(|| a.confidence.value().total_cmp(&b.confidence.value()))
        });
        Ok(Self { page, detections })
    }

    pub const fn page(&self) -> PixelSize {
        self.page
    }

    pub fn detections(&self) -> &[Detection] {
        &self.detections
    }

    /// Cajas de los globos.
    pub fn bubbles(&self) -> impl Iterator<Item = Rect> {
        self.detections
            .iter()
            .filter(|found| found.class == DetectionClass::Bubble)
            .map(|found| found.bbox)
    }

    /// Resumen de las cajas de los globos, sin su confianza.
    pub(crate) fn bubbles_digest(&self) -> Fingerprint {
        let mut h = FingerprintHasher::new("musubi.pipeline.detected_bubbles");
        for bbox in self.bubbles() {
            hash_rect(&mut h, bbox);
        }
        h.finish()
    }

    /// Bytes del recurso. Las mismas cajas dan siempre los mismos.
    pub fn encode(&self) -> Result<Vec<u8>, DetectionsError> {
        let stored = Stored {
            format_version: FORMAT_VERSION,
            page: [self.page.width(), self.page.height()],
            detections: self.detections.iter().map(StoredDetection::from).collect(),
        };
        let bytes = serde_json::to_vec(&stored).map_err(|_| DetectionsError::Malformed)?;
        check_length(&bytes)?;
        Ok(bytes)
    }

    /// Lee y valida el recurso de una página de ese tamaño.
    pub fn decode(bytes: &[u8], page: PixelSize) -> Result<Self, DetectionsError> {
        check_length(bytes)?;
        let version: StoredVersion =
            serde_json::from_slice(bytes).map_err(|_| DetectionsError::Malformed)?;
        if version.format_version != FORMAT_VERSION {
            return Err(DetectionsError::UnsupportedVersion);
        }
        let stored: Stored =
            serde_json::from_slice(bytes).map_err(|_| DetectionsError::Malformed)?;
        if stored.page != [page.width(), page.height()] {
            return Err(DetectionsError::WrongPage);
        }
        let detections = stored
            .detections
            .into_iter()
            .map(Detection::try_from)
            .collect::<Result<_, _>>()?;
        Self::new(page, detections)
    }
}

fn check_length(bytes: &[u8]) -> Result<(), DetectionsError> {
    if bytes.len() as u64 > MAX_DETECTIONS_BYTES {
        Err(DetectionsError::TooLarge)
    } else {
        Ok(())
    }
}

/// Se calcula en `f64` para que no dependa del redondeo.
fn fits(bbox: Rect, page: PixelSize) -> bool {
    let end = |start: f32, length: f32| f64::from(start) + f64::from(length);
    bbox.x() >= 0.0
        && bbox.y() >= 0.0
        && end(bbox.x(), bbox.width()) <= f64::from(page.width())
        && end(bbox.y(), bbox.height()) <= f64::from(page.height())
}

/// Lo único que se mira antes de conocer el formato.
#[derive(Deserialize)]
struct StoredVersion {
    format_version: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format_version: u32,
    /// Ancho y alto.
    page: [u32; 2],
    detections: Vec<StoredDetection>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDetection {
    class: StoredClass,
    confidence: f32,
    /// Origen, ancho y alto.
    bbox: [f32; 4],
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredClass {
    Bubble,
    TextBubble,
    TextFree,
}

impl From<&Detection> for StoredDetection {
    fn from(found: &Detection) -> Self {
        let bbox = found.bbox;
        // Sumar cero quita el signo de un cero negativo, que daría otro texto.
        let plain = |value: f32| value + 0.0;
        Self {
            class: match found.class {
                DetectionClass::Bubble => StoredClass::Bubble,
                DetectionClass::TextBubble => StoredClass::TextBubble,
                DetectionClass::TextFree => StoredClass::TextFree,
            },
            confidence: plain(found.confidence.value()),
            bbox: [bbox.x(), bbox.y(), bbox.width(), bbox.height()].map(plain),
        }
    }
}

impl TryFrom<StoredDetection> for Detection {
    type Error = DetectionsError;

    fn try_from(stored: StoredDetection) -> Result<Self, Self::Error> {
        let [x, y, width, height] = stored.bbox;
        Ok(Self {
            bbox: Rect::new(x, y, width, height).map_err(|_| DetectionsError::Malformed)?,
            class: match stored.class {
                StoredClass::Bubble => DetectionClass::Bubble,
                StoredClass::TextBubble => DetectionClass::TextBubble,
                StoredClass::TextFree => DetectionClass::TextFree,
            },
            confidence: Confidence::new(stored.confidence)
                .map_err(|_| DetectionsError::Malformed)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> PixelSize {
        PixelSize::new(1000, 1500).unwrap()
    }

    fn found(class: DetectionClass, confidence: f32, bbox: [f32; 4]) -> Detection {
        let [x, y, width, height] = bbox;
        Detection {
            bbox: Rect::new(x, y, width, height).unwrap(),
            class,
            confidence: Confidence::new(confidence).unwrap(),
        }
    }

    fn sample() -> Vec<Detection> {
        vec![
            found(DetectionClass::TextFree, 0.3, [600.0, 1000.5, 400.0, 499.5]),
            found(DetectionClass::TextBubble, 0.91, [120.0, 110.0, 80.0, 60.1]),
            found(DetectionClass::Bubble, 1.0, [-0.0, 0.0, 200.0, 150.0]),
        ]
    }

    #[test]
    fn the_format_is_fixed_and_does_not_depend_on_the_order() {
        let expected = concat!(
            r#"{"format_version":1,"page":[1000,1500],"detections":["#,
            r#"{"class":"bubble","confidence":1.0,"bbox":[0.0,0.0,200.0,150.0]},"#,
            r#"{"class":"text_bubble","confidence":0.91,"bbox":[120.0,110.0,80.0,60.1]},"#,
            r#"{"class":"text_free","confidence":0.3,"bbox":[600.0,1000.5,400.0,499.5]}]}"#,
        );
        let mut boxes = sample();
        for _ in 0..boxes.len() {
            boxes.rotate_left(1);
            let page = PageDetections::new(page(), boxes.clone()).unwrap();
            assert_eq!(page.encode().unwrap(), expected.as_bytes());
        }
        // Dos cajas en el mismo sitio.
        let bbox = [1.0, 1.0, 5.0, 5.0];
        let mut twins = vec![
            found(DetectionClass::TextFree, 0.5, bbox),
            found(DetectionClass::TextFree, 0.4, bbox),
            found(DetectionClass::Bubble, 0.9, bbox),
        ];
        let first = PageDetections::new(page(), twins.clone()).unwrap();
        twins.reverse();
        assert_eq!(PageDetections::new(page(), twins).unwrap(), first);
    }

    #[test]
    fn the_same_boxes_are_read_back() {
        // Valores repartidos por todos los exponentes que caben en la página.
        let mut seed = 1_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        };
        let mut side = |limit: f32| loop {
            let value = f32::from_bits(next() & 0x7fff_ffff);
            if value > 0.0 && value < limit {
                return value;
            }
        };
        let boxes: Vec<Detection> = (0..MAX_DETECTIONS)
            .map(|_| {
                let bbox = [side(400.0), side(400.0), side(500.0), side(900.0)];
                found(DetectionClass::TextFree, side(1.0), bbox)
            })
            .collect();
        let written = PageDetections::new(page(), boxes).unwrap();
        let bytes = written.encode().unwrap();
        assert_eq!(PageDetections::decode(&bytes, page()).unwrap(), written);
        let empty = PageDetections::new(page(), Vec::new()).unwrap();
        let bytes = empty.encode().unwrap();
        assert_eq!(PageDetections::decode(&bytes, page()).unwrap(), empty);
    }

    #[test]
    fn only_boxes_inside_the_page_are_written() {
        let one = |bbox| {
            let boxes = vec![found(DetectionClass::Bubble, 0.5, bbox)];
            PageDetections::new(page(), boxes).map(|_| ())
        };
        assert_eq!(one([0.0, 0.0, 1000.0, 1500.0]), Ok(()));
        for bbox in [
            [-0.5, 0.0, 10.0, 10.0],
            [0.0, -0.5, 10.0, 10.0],
            [990.0, 0.0, 10.5, 10.0],
            [0.0, 1490.0, 10.0, 10.5],
        ] {
            assert_eq!(one(bbox), Err(DetectionsError::OutsidePage), "{bbox:?}");
        }
        let many = vec![sample()[1]; MAX_DETECTIONS + 1];
        assert_eq!(
            PageDetections::new(page(), many),
            Err(DetectionsError::TooLarge)
        );
    }

    #[test]
    fn a_hostile_file_is_rejected() {
        let with = |detection: &str| {
            format!(r#"{{"format_version":1,"page":[1000,1500],"detections":[{detection}]}}"#)
        };
        let boxed = |bbox: &str| {
            with(&format!(
                r#"{{"class":"bubble","confidence":0.5,"bbox":{bbox}}}"#
            ))
        };
        let good = boxed("[1,2,3,4]");
        assert!(PageDetections::decode(good.as_bytes(), page()).is_ok());
        let item = r#"{"class":"bubble","confidence":0.5,"bbox":[1,2,3,4]}"#;
        let many = vec![item; MAX_DETECTIONS + 1].join(",");
        for (text, expected) in [
            (String::new(), DetectionsError::Malformed),
            ("{}".to_owned(), DetectionsError::Malformed),
            ("[".repeat(100_000), DetectionsError::Malformed),
            (format!("{good}{good}"), DetectionsError::Malformed),
            (
                good[..good.len() - 1].to_owned(),
                DetectionsError::Malformed,
            ),
            (good.replace("bubble", "otra"), DetectionsError::Malformed),
            (good.replace("0.5", "1.5"), DetectionsError::Malformed),
            (good.replace("0.5", "-0.1"), DetectionsError::Malformed),
            (good.replace("0.5", "null"), DetectionsError::Malformed),
            (good.replace("0.5", "NaN"), DetectionsError::Malformed),
            (
                good.replace("\"class\"", "\"extra\":1,\"class\""),
                DetectionsError::Malformed,
            ),
            (
                good.replace("\"page\"", "\"extra\":1,\"page\""),
                DetectionsError::Malformed,
            ),
            (boxed("[1,2,3]"), DetectionsError::Malformed),
            (boxed("[1,2,0,4]"), DetectionsError::Malformed),
            (boxed("[1,2,-3,4]"), DetectionsError::Malformed),
            (boxed("[1e39,2,3,4]"), DetectionsError::Malformed),
            (boxed("[999,2,3,4]"), DetectionsError::OutsidePage),
            (boxed("[-1,2,3,4]"), DetectionsError::OutsidePage),
            (
                good.replace("[1000,1500]", "[1500,1000]"),
                DetectionsError::WrongPage,
            ),
            // Una versión posterior puede tener otros campos.
            (
                r#"{"format_version":2,"boxes":[]}"#.to_owned(),
                DetectionsError::UnsupportedVersion,
            ),
            (with(&many), DetectionsError::TooLarge),
            (
                format!("{good}{}", " ".repeat(MAX_DETECTIONS_BYTES as usize)),
                DetectionsError::TooLarge,
            ),
        ] {
            let shown: String = text.chars().take(120).collect();
            assert_eq!(
                PageDetections::decode(text.as_bytes(), page()),
                Err(expected),
                "{shown}"
            );
        }
    }
}
