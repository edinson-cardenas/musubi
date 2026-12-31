//! Recuentos de las métricas de visión (§9). Solo llevan cifras: ni texto ni rutas.

use std::collections::BTreeMap;

use musubi_pipeline::Rect;
use serde::Serialize;

/// IoU desde el que una detección corresponde a una referencia (§9).
pub(super) const MIN_IOU: f64 = 0.5;
/// Objetivos de la máscara de texto (D7).
pub(super) const MASK_COVERAGE: f64 = 0.95;
pub(super) const MASK_PRECISION: f64 = 0.90;

/// Recuentos que se suman de página en página.
pub(super) trait Combine {
    fn combine(&mut self, other: &Self);
}

impl Combine for u64 {
    fn combine(&mut self, other: &Self) {
        *self += other;
    }
}

impl Combine for f64 {
    fn combine(&mut self, other: &Self) {
        *self += other;
    }
}

impl<K: Ord + Clone, V: Combine + Default> Combine for BTreeMap<K, V> {
    fn combine(&mut self, other: &Self) {
        for (key, value) in other {
            self.entry(key.clone()).or_default().combine(value);
        }
    }
}

macro_rules! counts {
    ($($(#[$about:meta])* $name:ident { $($(#[$note:meta])* $field:ident: $kind:ty,)* })*) => {$(
        $(#[$about])*
        #[derive(Debug, Clone, Default, PartialEq, Serialize)]
        pub(super) struct $name { $($(#[$note])* pub(super) $field: $kind,)* }

        impl Combine for $name {
            fn combine(&mut self, other: &Self) {
                $(self.$field.combine(&other.$field);)*
            }
        }
    )*};
}

counts! {
    /// Todo lo que se mide de un grupo de páginas.
    Counts {
        pages: u64,
        detection: Detection,
        classification: Classification,
        order: Order,
        /// Solo las páginas con la máscara de globos revisada.
        balloons: Balloons,
        balloons_with_reference_boxes: Balloons,
        /// Solo las páginas con la máscara de texto revisada, por tipo de fondo.
        text_mask: BTreeMap<Background, TextPixels>,
        ocr: Ocr,
        /// Unidades sin resultado, por etapa: lo que les falta cuenta como error.
        failed_units: BTreeMap<&'static str, u64>,
        failed_units_with_reference_boxes: BTreeMap<&'static str, u64>,
    }

    Detection {
        references: u64,
        detections: u64,
        matched: u64,
        by_kind: BTreeMap<&'static str, Found>,
        /// Lo mismo si solo contaran las cajas con esa confianza o más.
        by_confidence: BTreeMap<&'static str, AtConfidence>,
    }

    Found {
        references: u64,
        matched: u64,
    }

    AtConfidence {
        detections: u64,
        matched: u64,
    }

    /// Regiones detectadas que corresponden a una referencia.
    Classification {
        matched: u64,
        /// Con el grupo correcto: se limpia o se protege.
        correct_group: u64,
        by_kind: BTreeMap<&'static str, Classified>,
        /// Lo que se limpiaría sin deber.
        wrongly_cleanable: WronglyCleanable,
    }

    /// Por el tipo de la referencia.
    Classified {
        matched: u64,
        correct_group: u64,
        same_kind: u64,
        /// Con duda no se limpian, sea cual sea su tipo.
        doubtful: u64,
    }

    WronglyCleanable {
        /// Onomatopeyas y texto del escenario.
        protected_regions: u64,
        /// Detecciones que no corresponden a ninguna referencia.
        false_detections: u64,
        /// De todas ellas, las que se quedarían sin limpiar por la duda.
        doubtful: u64,
        /// Píxeles de las demás que se borrarían: los que marca su máscara de texto dentro
        /// de la de su globo, si las dos son aptas.
        pixels: u64,
    }

    /// Pares consecutivos de la referencia.
    Order {
        pairs: u64,
        /// Con las cajas del detector: un par con una región sin detectar es un fallo.
        kept: u64,
        /// Con las cajas de la referencia.
        kept_with_reference_boxes: u64,
    }

    Balloons {
        references: u64,
        iou_sum: f64,
        missing: u64,
        masks: BalloonMasks,
    }

    /// Máscara de globo de cada texto.
    BalloonMasks {
        masks: u64,
        /// Las que permiten limpiar.
        usable: u64,
        /// Aptas que se salen de su globo, y cuántos píxeles.
        usable_with_outside: u64,
        outside_pixels: u64,
    }

    /// Píxeles dentro de las cajas de la referencia, antes de dilatar (D7).
    TextPixels {
        regions: u64,
        missing: u64,
        usable: u64,
        /// Regiones que alcanzan por sí solas los dos objetivos.
        on_target: u64,
        reference: u64,
        predicted: u64,
        common: u64,
    }

    Ocr {
        /// Por tipo, con las cajas de la referencia: mide solo la lectura.
        with_reference_boxes: BTreeMap<&'static str, Reading>,
        /// Por tipo, con las cajas del detector: un texto sin detectar es todo errores.
        with_detected_boxes: BTreeMap<&'static str, Reading>,
        /// Por tipo y confianza mínima, con las cajas de la referencia.
        by_confidence: BTreeMap<&'static str, BTreeMap<&'static str, Trust>>,
        /// Textos cuya referencia lleva símbolos, que no se comparan.
        texts_with_symbols: u64,
        /// Textos que son solo símbolos: no se miden.
        only_symbols: u64,
    }

    Reading {
        texts: u64,
        exact: u64,
        missing: u64,
        characters: u64,
        errors: u64,
    }

    /// Qué pasaría si se dieran por buenas las lecturas desde una confianza.
    Trust {
        accepted: u64,
        accepted_wrong: u64,
        rejected: u64,
        rejected_right: u64,
    }
}

/// Fondo que rodea un texto, calculado con la regla del relleno plano (§6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Background {
    Flat,
    NotFlat,
    /// No hay fondo que medir: la referencia no marca texto, u otros lo rodean.
    Unknown,
}

/// Confianzas para las que se informa qué pasaría.
pub(super) const CONFIDENCES: [(f32, &str); 9] = [
    (0.3, "0.30"),
    (0.4, "0.40"),
    (0.5, "0.50"),
    (0.6, "0.60"),
    (0.7, "0.70"),
    (0.8, "0.80"),
    (0.85, "0.85"),
    (0.9, "0.90"),
    (0.95, "0.95"),
];

/// Pareja de cada referencia. Se emparejan primero las cajas con más IoU, y cada una se
/// usa una sola vez.
pub(super) fn pair_boxes(references: &[Rect], found: &[Rect]) -> Vec<Option<usize>> {
    let mut candidates: Vec<(f64, usize, usize)> = references
        .iter()
        .enumerate()
        .flat_map(|(reference, expected)| {
            found
                .iter()
                .enumerate()
                .map(move |(index, bbox)| (expected.iou(*bbox), reference, index))
        })
        .filter(|(iou, ..)| *iou >= MIN_IOU)
        .collect();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut pairs = vec![None; references.len()];
    let mut used = vec![false; found.len()];
    for (_, reference, index) in candidates {
        if pairs[reference].is_none() && !used[index] {
            pairs[reference] = Some(index);
            used[index] = true;
        }
    }
    pairs
}

/// Pares consecutivos que conservan su orden. `found` lleva, en el orden de la
/// referencia, el puesto calculado de cada región, si se encontró.
pub(super) fn kept_pairs(found: &[Option<u32>]) -> u64 {
    found
        .windows(2)
        .filter(|pair| matches!(pair, [Some(first), Some(second)] if first < second))
        .count() as u64
}

impl TextPixels {
    /// Una región con texto en la referencia.
    pub(super) fn region(reference: u64, predicted: u64, common: u64) -> Self {
        let mut region = Self {
            regions: 1,
            reference,
            predicted,
            common,
            ..Self::default()
        };
        let reaches = |value: Option<f64>, target| value.is_some_and(|value| value >= target);
        region.on_target = u64::from(
            reaches(region.coverage(), MASK_COVERAGE)
                && reaches(region.precision(), MASK_PRECISION),
        );
        region
    }

    pub(super) fn coverage(&self) -> Option<f64> {
        ratio(self.common as f64, self.reference)
    }

    pub(super) fn precision(&self) -> Option<f64> {
        ratio(self.common as f64, self.predicted)
    }
}

impl Trust {
    pub(super) fn of(is_accepted: bool, is_right: bool) -> Self {
        Self {
            accepted: u64::from(is_accepted),
            accepted_wrong: u64::from(is_accepted && !is_right),
            rejected: u64::from(!is_accepted),
            rejected_right: u64::from(!is_accepted && is_right),
        }
    }
}

/// `None` si no hay nada que medir.
pub(super) fn ratio(numerator: f64, denominator: u64) -> Option<f64> {
    (denominator > 0).then(|| numerator / denominator as f64)
}

/// Resultado de una métrica, con su objetivo si lo tiene (§9).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct Outcome {
    pub(super) metric: &'static str,
    pub(super) numerator: f64,
    pub(super) denominator: u64,
    /// `None` si no hay nada que medir.
    pub(super) value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) at_least: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) at_most: Option<f64>,
    /// `None` sin objetivo o sin nada que medir.
    pub(super) met: Option<bool>,
    /// El numerador suma proporciones: no es un recuento.
    #[serde(skip)]
    pub(super) is_mean: bool,
    /// Cómo se llama en pantalla.
    #[serde(skip)]
    pub(super) label: &'static str,
}

/// Tipos que cuentan como globos.
const BALLOON_KINDS: [&str; 2] = ["DialogueBubble", "ThoughtBubble"];

impl Counts {
    /// Métricas del §9, en su orden. Solo el japonés tiene objetivo de lectura.
    pub(super) fn outcomes(&self, is_japanese: bool) -> Vec<Outcome> {
        let measure = |metric, label, numerator: f64, denominator| {
            let value = ratio(numerator, denominator);
            Outcome {
                metric,
                numerator,
                denominator,
                value,
                at_least: None,
                at_most: None,
                met: None,
                is_mean: false,
                label,
            }
        };
        let mean = |outcome| Outcome {
            is_mean: true,
            ..outcome
        };
        let at_least = |mut outcome: Outcome, target: f64| {
            outcome.at_least = Some(target);
            outcome.met = outcome.value.map(|value| value >= target);
            outcome
        };
        let at_most = |mut outcome: Outcome, target: f64| {
            outcome.at_most = Some(target);
            outcome.met = outcome.value.map(|value| value <= target);
            outcome
        };

        let found = &self.detection;
        let kinds = &self.classification;
        let mut pixels = TextPixels::default();
        for background in self.text_mask.values() {
            pixels.combine(background);
        }
        let balloon_texts = |texts: &BTreeMap<&'static str, Reading>| {
            let mut all = Reading::default();
            for kind in BALLOON_KINDS {
                all.combine(texts.get(kind).unwrap_or(&Reading::default()));
            }
            all
        };
        let read = balloon_texts(&self.ocr.with_reference_boxes);
        let read_detected = balloon_texts(&self.ocr.with_detected_boxes);
        let reading = measure(
            "ocr_cer_balloons",
            "Lectura en globos, errores",
            read.errors as f64,
            read.characters,
        );
        vec![
            at_least(
                measure(
                    "detection_coverage",
                    "Detección, cobertura",
                    found.matched as f64,
                    found.references,
                ),
                0.95,
            ),
            measure(
                "detection_precision",
                "Detección, precisión",
                found.matched as f64,
                found.detections,
            ),
            at_least(
                measure(
                    "classification_group",
                    "Limpiar o proteger",
                    kinds.correct_group as f64,
                    kinds.matched,
                ),
                0.90,
            ),
            at_least(
                mean(measure(
                    "balloon_iou",
                    "Forma del globo",
                    self.balloons.iou_sum,
                    self.balloons.references,
                )),
                0.85,
            ),
            mean(measure(
                "balloon_iou_with_reference_boxes",
                "Forma del globo, con las cajas anotadas",
                self.balloons_with_reference_boxes.iou_sum,
                self.balloons_with_reference_boxes.references,
            )),
            at_least(
                measure(
                    "text_mask_coverage",
                    "Máscara de texto, cobertura",
                    pixels.common as f64,
                    pixels.reference,
                ),
                MASK_COVERAGE,
            ),
            at_least(
                measure(
                    "text_mask_precision",
                    "Máscara de texto, precisión",
                    pixels.common as f64,
                    pixels.predicted,
                ),
                MASK_PRECISION,
            ),
            at_least(
                measure(
                    "reading_order",
                    "Orden de lectura",
                    self.order.kept as f64,
                    self.order.pairs,
                ),
                0.95,
            ),
            measure(
                "reading_order_with_reference_boxes",
                "Orden de lectura, con las cajas anotadas",
                self.order.kept_with_reference_boxes as f64,
                self.order.pairs,
            ),
            if is_japanese {
                at_most(reading, 0.10)
            } else {
                reading
            },
            measure(
                "ocr_cer_balloons_with_detected_boxes",
                "Lectura en globos, con las cajas detectadas",
                read_detected.errors as f64,
                read_detected.characters,
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(x, y, width, height).unwrap()
    }

    #[test]
    fn boxes_are_paired_one_to_one_from_the_closest() {
        let first = rect(0.0, 0.0, 100.0, 10.0);
        let second = rect(20.0, 0.0, 100.0, 10.0);
        // Se parece a las dos, y más a la segunda.
        let found = rect(15.0, 0.0, 100.0, 10.0);
        assert_eq!(pair_boxes(&[first, second], &[found]), [None, Some(0)]);
        assert_eq!(pair_boxes(&[second, first], &[found]), [Some(0), None]);
        // Dos detecciones iguales: solo cuenta una.
        assert_eq!(pair_boxes(&[first], &[first, first]), [Some(0)]);
        // La segunda referencia se queda con lo que no quiso la primera.
        assert_eq!(
            pair_boxes(&[first, second], &[found, first]),
            [Some(1), Some(0)]
        );
        // El límite es inclusivo: la mitad de la unión.
        assert_eq!(
            pair_boxes(&[first], &[rect(0.0, 0.0, 50.0, 10.0)]),
            [Some(0)]
        );
        assert_eq!(pair_boxes(&[first], &[rect(0.0, 0.0, 49.0, 10.0)]), [None]);
        assert!(pair_boxes(&[], &[first]).is_empty());
    }

    #[test]
    fn a_pair_is_kept_if_both_were_found_in_order() {
        assert_eq!(kept_pairs(&[Some(1), Some(2), Some(5)]), 2);
        assert_eq!(kept_pairs(&[Some(2), Some(1), Some(3)]), 1);
        assert_eq!(kept_pairs(&[Some(1), None, Some(3)]), 0);
        assert_eq!(kept_pairs(&[Some(1), Some(1)]), 0);
        assert_eq!(kept_pairs(&[Some(1)]) + kept_pairs(&[]), 0);
    }

    #[test]
    fn a_region_reaches_the_mask_targets_only_with_both() {
        let on_target = |reference, predicted, common| {
            TextPixels::region(reference, predicted, common).on_target
        };
        assert_eq!(on_target(100, 100, 95), 1);
        assert_eq!(on_target(100, 100, 94), 0);
        assert_eq!(on_target(100, 105, 95), 1);
        assert_eq!(on_target(100, 106, 95), 0);
        assert_eq!(on_target(100, 0, 0), 0);
    }

    /// Cada objetivo de §9, justo en su valor y un poco peor.
    #[test]
    fn each_target_includes_its_value() {
        let met = |change: &dyn Fn(&mut Counts)| {
            let mut counts = Counts::default();
            change(&mut counts);
            let outcomes = counts.outcomes(true).into_iter();
            let known = outcomes.filter_map(|outcome| Some((outcome.metric, outcome.met?)));
            known.collect::<Vec<_>>()
        };
        for (is_met, matched, grouped, iou, coverage, precision, kept, errors) in [
            (true, 95, 90, 85.0, 95, 90, 95, 10),
            (false, 94, 89, 84.9, 94, 89, 94, 11),
        ] {
            assert_eq!(
                met(&|counts| {
                    counts.detection.references = 100;
                    counts.detection.matched = matched;
                }),
                [("detection_coverage", is_met)]
            );
            assert_eq!(
                met(&|counts| {
                    counts.classification.matched = 100;
                    counts.classification.correct_group = grouped;
                }),
                [("classification_group", is_met)]
            );
            assert_eq!(
                met(&|counts| {
                    counts.balloons.references = 100;
                    counts.balloons.iou_sum = iou;
                }),
                [("balloon_iou", is_met)]
            );
            assert_eq!(
                met(&|counts| {
                    let pixels = TextPixels::region(100, 0, coverage);
                    counts.text_mask.insert(Background::NotFlat, pixels);
                }),
                [("text_mask_coverage", is_met)]
            );
            assert_eq!(
                met(&|counts| {
                    let pixels = TextPixels::region(0, 100, precision);
                    counts.text_mask.insert(Background::Flat, pixels);
                }),
                [("text_mask_precision", is_met)]
            );
            assert_eq!(
                met(&|counts| {
                    counts.order.pairs = 100;
                    counts.order.kept = kept;
                }),
                [("reading_order", is_met)]
            );
            assert_eq!(
                met(&|counts| {
                    let reading = Reading {
                        characters: 100,
                        errors,
                        ..Reading::default()
                    };
                    counts
                        .ocr
                        .with_reference_boxes
                        .insert("ThoughtBubble", reading);
                }),
                [("ocr_cer_balloons", is_met)]
            );
        }
    }

    #[test]
    fn pages_are_added_up_and_compared_with_the_targets() {
        let page = |matched, common, errors| {
            let mut page = Counts {
                pages: 1,
                ..Counts::default()
            };
            page.detection = Detection {
                references: 10,
                detections: 8,
                matched,
                ..Detection::default()
            };
            page.text_mask
                .insert(Background::Flat, TextPixels::region(100, 100, common));
            for (kind, errors) in [("DialogueBubble", errors), ("SfxFloating", 50)] {
                let reading = Reading {
                    texts: 1,
                    characters: 100,
                    errors,
                    ..Reading::default()
                };
                page.ocr.with_reference_boxes.insert(kind, reading);
            }
            page
        };
        let mut total = page(10, 100, 5);
        total.combine(&page(9, 90, 15));
        assert_eq!(total.pages, 2);
        let find = |is_japanese, metric| {
            total
                .outcomes(is_japanese)
                .into_iter()
                .find(|outcome| outcome.metric == metric)
                .unwrap()
        };
        let coverage = find(true, "detection_coverage");
        assert_eq!((coverage.numerator, coverage.denominator), (19.0, 20));
        assert_eq!((coverage.value, coverage.met), (Some(0.95), Some(true)));
        let precision = find(true, "detection_precision");
        assert_eq!((precision.denominator, precision.met), (16, None));
        assert_eq!(find(true, "text_mask_coverage").met, Some(true));
        // Solo los globos, y solo el japonés tiene objetivo.
        let reading = find(true, "ocr_cer_balloons");
        assert_eq!((reading.value, reading.met), (Some(0.1), Some(true)));
        assert_eq!(find(false, "ocr_cer_balloons").met, None);
        // Sin nada que medir no se alcanza ni se falla.
        let empty = find(true, "balloon_iou");
        assert_eq!((empty.value, empty.met), (None, None));
    }
}
