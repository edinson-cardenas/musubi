//! Recurso [`AssetRole::Detections`]: todas las cajas del detector en una
//! página, también las `bubble`, que no son regiones (§6.4).
//!
//! De él leen las etapas siguientes el globo que contiene un texto y la clase
//! con la que se detectó. Es un JSON con una sola forma posible para las mismas
//! cajas: orden fijo de claves y de cajas, y sin la versión del detector, que
//! está en la huella de la unidad. Así, repetir la detección con el mismo
//! resultado no invalida a quien lo lee (§5.1).
//!
//! El formato 1 no decía si el detector dudó entre las dos clases de texto. No se
//! lee como si no hubiera duda: se rechaza, y la página se detecta de nuevo porque
//! también cambió la versión del detector.
//!
//! El proyecto puede venir de otra persona: al leerlo se limitan su tamaño y el
//! número de cajas, y se comprueba que sean de la página.
//!
//! [`AssetRole::Detections`]: musubi_domain::AssetRole::Detections

use musubi_domain::stages::vision::{DetectedText, Detection, DetectionClass};
use musubi_domain::{Confidence, IOU_THRESHOLD, PixelSize, Rect};
use serde::{Deserialize, Serialize};

const FORMAT_VERSION: u32 = 2;

/// Parte de la caja de una región que debe quedar dentro de un globo detectado
/// para que la contenga.
const MIN_CONTAINED: f64 = 0.5;

/// Parte de la menor de dos cajas desde la que un texto detectado y una región se
/// solapan de forma relevante, aunque sean de tamaños muy distintos.
const MIN_SHARED: f64 = 0.5;

/// Versión de la regla de [`PageDetections::is_outside_bubble`], con los umbrales que usa.
/// Entra en la huella de `bubble_seg`.
pub(crate) const OUTSIDE_BUBBLE_VERSION: &str = "1";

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
                .then_with(|| a.is_class_doubtful.cmp(&b.is_class_doubtful))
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

    /// Globo que contiene una región: el que más parte de su caja cubre, si llega a
    /// [`MIN_CONTAINED`]. Entre los que cubren lo mismo, el menor, que es el más
    /// ajustado. Si también tienen la misma área, el primero.
    pub(crate) fn container(&self, region: Rect) -> Option<Rect> {
        let covered = |bubble: Rect| bubble.intersection_area(region);
        self.bubbles()
            .filter(|bubble| covered(*bubble) >= MIN_CONTAINED * region.area())
            .min_by(|a, b| {
                covered(*b)
                    .total_cmp(&covered(*a))
                    .then_with(|| a.area().total_cmp(&b.area()))
            })
    }

    /// Texto detectado que corresponde a una región: el de mayor IoU, si llega al
    /// que empareja una detección con una región (§4.4). Con el mismo, el primero.
    ///
    /// Si ninguno llega, porque el editor cambió la caja, un texto que puede ser arte
    /// no se pierde: el de mayor IoU entre los que comparten con la región al menos
    /// [`MIN_SHARED`] de una de las dos cajas, y siempre con duda.
    pub(crate) fn text_at(&self, region: Rect) -> Option<DetectedText> {
        let closest = |is_candidate: &dyn Fn(&Detection) -> bool| {
            let mut best: Option<(f64, &Detection)> = None;
            for found in &self.detections {
                let iou = found.bbox.iou(region);
                if found.class != DetectionClass::Bubble
                    && best.is_none_or(|(known, _)| iou > known)
                    && is_candidate(found)
                {
                    best = Some((iou, found));
                }
            }
            best.map(|(_, found)| found)
        };
        if let Some(found) = closest(&|found| found.bbox.iou(region) >= IOU_THRESHOLD) {
            return Some(DetectedText {
                class: found.class,
                is_class_doubtful: found.is_class_doubtful,
            });
        }
        let may_be_art = |found: &Detection| {
            (found.class == DetectionClass::TextFree || found.is_class_doubtful)
                && found.bbox.intersection_area(region)
                    >= MIN_SHARED * found.bbox.area().min(region.area())
        };
        closest(&may_be_art).map(|found| DetectedText {
            class: found.class,
            is_class_doubtful: true,
        })
    }

    /// El texto de una región está fuera de todo globo: ninguno la contiene y el
    /// detector no vio su texto dentro de uno (§6.4). Un texto sin detección, como el de
    /// una caja hecha a mano, también puede estarlo.
    pub(crate) fn is_outside_bubble(&self, region: Rect) -> bool {
        self.container(region).is_none()
            && self
                .text_at(region)
                .is_none_or(|text| text.class != DetectionClass::TextBubble)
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
    class_doubtful: bool,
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
            class_doubtful: found.is_class_doubtful,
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
            is_class_doubtful: stored.class_doubtful,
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
            is_class_doubtful: false,
        }
    }

    fn doubtful(found: Detection) -> Detection {
        Detection {
            is_class_doubtful: true,
            ..found
        }
    }

    fn sample() -> Vec<Detection> {
        vec![
            doubtful(found(
                DetectionClass::TextFree,
                0.3,
                [600.0, 1000.5, 400.0, 499.5],
            )),
            found(DetectionClass::TextBubble, 0.91, [120.0, 110.0, 80.0, 60.1]),
            found(DetectionClass::Bubble, 1.0, [-0.0, 0.0, 200.0, 150.0]),
        ]
    }

    #[test]
    fn the_format_is_fixed_and_does_not_depend_on_the_order() {
        let expected = concat!(
            r#"{"format_version":2,"page":[1000,1500],"detections":["#,
            r#"{"class":"bubble","class_doubtful":false,"confidence":1.0,"bbox":[0.0,0.0,200.0,150.0]},"#,
            r#"{"class":"text_bubble","class_doubtful":false,"confidence":0.91,"bbox":[120.0,110.0,80.0,60.1]},"#,
            r#"{"class":"text_free","class_doubtful":true,"confidence":0.3,"bbox":[600.0,1000.5,400.0,499.5]}]}"#,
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
            doubtful(found(DetectionClass::TextFree, 0.4, bbox)),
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
    fn the_container_is_the_tightest_bubble_that_covers_the_most() {
        let region = Rect::new(20.0, 20.0, 40.0, 20.0).unwrap();
        let whole = [0.0, 0.0, 200.0, 300.0];
        let tight = [15.0, 15.0, 50.0, 30.0];
        // La misma área que el anterior, y también lo contiene.
        let same_area = [15.0, 10.0, 50.0, 30.0];
        let half = [40.0, 0.0, 50.0, 100.0];
        let less = [40.5, 0.0, 50.0, 100.0];
        let find = |bubbles: &[[f32; 4]]| {
            let mut boxes: Vec<Detection> = bubbles
                .iter()
                .map(|bbox| found(DetectionClass::Bubble, 0.5, *bbox))
                .collect();
            // Un texto no contiene nada.
            boxes.push(found(DetectionClass::TextFree, 0.9, tight));
            let container = PageDetections::new(page(), boxes)
                .unwrap()
                .container(region);
            container.map(|bbox| [bbox.x(), bbox.y(), bbox.width(), bbox.height()])
        };
        assert_eq!(find(&[]), None);
        assert_eq!(find(&[less]), None);
        assert_eq!(find(&[less, half]), Some(half));
        for bubbles in [
            [half, whole, tight],
            [tight, half, whole],
            [whole, tight, half],
        ] {
            assert_eq!(find(&bubbles), Some(tight));
        }
        assert_eq!(find(&[tight, same_area]), Some(same_area));
    }

    #[test]
    fn the_text_of_a_region_is_the_one_that_overlaps_it_the_most() {
        let region = Rect::new(100.0, 100.0, 100.0, 100.0).unwrap();
        // IoU de 0,5 y algo menos.
        let half = [100.0, 100.0, 100.0, 50.0];
        let less = [100.0, 100.0, 100.0, 49.0];
        let close = [100.0, 100.0, 100.0, 90.0];
        let find = |boxes: Vec<Detection>| {
            let text = PageDetections::new(page(), boxes).unwrap().text_at(region);
            text.map(|text| (text.class, text.is_class_doubtful))
        };
        let free = |bbox| found(DetectionClass::TextFree, 0.9, bbox);
        let inside = |bbox| found(DetectionClass::TextBubble, 0.3, bbox);
        assert_eq!(find(Vec::new()), None);
        assert_eq!(find(vec![inside(less)]), None);
        assert_eq!(
            find(vec![free(less)]),
            Some((DetectionClass::TextFree, true))
        );
        assert_eq!(
            find(vec![free(half)]),
            Some((DetectionClass::TextFree, false))
        );
        assert_eq!(
            find(vec![free(half), doubtful(inside(close))]),
            Some((DetectionClass::TextBubble, true))
        );
        // Un texto que puede ser arte se conserva, con duda, si comparte la mitad de una
        // de las cajas. Un diálogo claro de otro tamaño, no.
        let inner = [110.0, 110.0, 40.0, 40.0];
        let outer = [50.0, 50.0, 300.0, 300.0];
        let (shared, not_shared) = ([180.0, 100.0, 40.0, 40.0], [181.0, 100.0, 40.0, 40.0]);
        for bbox in [inner, outer, shared] {
            assert_eq!(
                find(vec![free(bbox)]),
                Some((DetectionClass::TextFree, true))
            );
            assert_eq!(
                find(vec![doubtful(inside(bbox))]),
                Some((DetectionClass::TextBubble, true))
            );
            assert_eq!(find(vec![inside(bbox)]), None);
        }
        assert_eq!(find(vec![free(not_shared)]), None);
        // Solo si ninguno corresponde a la región.
        assert_eq!(
            find(vec![free(inner), inside(close)]),
            Some((DetectionClass::TextBubble, false))
        );
        // El globo no es texto.
        let bubble = found(DetectionClass::Bubble, 0.9, [100.0, 100.0, 100.0, 100.0]);
        assert_eq!(find(vec![bubble]), None);
        assert_eq!(
            find(vec![bubble, free(close)]),
            Some((DetectionClass::TextFree, false))
        );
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
            format!(r#"{{"format_version":2,"page":[1000,1500],"detections":[{detection}]}}"#)
        };
        let boxed = |bbox: &str| {
            with(&format!(
                r#"{{"class":"bubble","class_doubtful":false,"confidence":0.5,"bbox":{bbox}}}"#
            ))
        };
        let good = boxed("[1,2,3,4]");
        assert!(PageDetections::decode(good.as_bytes(), page()).is_ok());
        let item = r#"{"class":"bubble","class_doubtful":false,"confidence":0.5,"bbox":[1,2,3,4]}"#;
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
            (
                good.replace("\"class_doubtful\":false,", ""),
                DetectionsError::Malformed,
            ),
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
            // La versión anterior no decía si la clase era dudosa.
            (
                r#"{"format_version":1,"page":[1000,1500],"detections":[]}"#.to_owned(),
                DetectionsError::UnsupportedVersion,
            ),
            // Una versión posterior puede tener otros campos.
            (
                r#"{"format_version":3,"boxes":[]}"#.to_owned(),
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
