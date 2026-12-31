//! Resultado de la medición, en pantalla y en JSON. Solo lleva alias, números de página
//! y cifras: ni texto ni rutas.

use std::collections::BTreeMap;
use std::path::Path;

use musubi_pipeline::{PipelineConfig, SourceLanguage, stage_name};
use serde::Serialize;

use super::dataset::Chapter;
use super::metrics::{Combine, Counts, Outcome};
use super::{BenchError, Measured, STAGES, split_label, total};
use crate::Session;
use crate::corpus::CorpusSplit;
use crate::error::CommandError;
use crate::labels::count;
use crate::report::write_json;

const FORMAT_VERSION: u32 = 1;

#[derive(Serialize)]
pub(super) struct Results {
    format_version: u32,
    musubi_version: &'static str,
    configuration: Configuration,
    /// Nunca se suman dos particiones ni dos idiomas.
    groups: Vec<Group>,
    chapters: Vec<ChapterResult>,
}

/// Todo lo que decide el resultado además de las páginas.
#[derive(Serialize)]
struct Configuration {
    detection: BTreeMap<&'static str, String>,
    text_mask_version: String,
    reading_order_version: String,
    /// Lector de cada idioma medido.
    ocr: BTreeMap<&'static str, String>,
    stage_versions: BTreeMap<&'static str, String>,
}

#[derive(Serialize)]
struct Group {
    split: CorpusSplit,
    source_language: &'static str,
    chapters: usize,
    outcomes: Vec<Outcome>,
    counts: Counts,
}

#[derive(Serialize)]
struct ChapterResult {
    alias: String,
    split: CorpusSplit,
    source_language: &'static str,
    /// Huella de la muestra: cambia con cualquier anotación o máscara.
    sample: String,
    pages: usize,
    measured_pages: usize,
    /// Lo que tardaron las etapas con el detector. El primer capítulo que usa un modelo
    /// incluye su carga.
    seconds: f64,
    by_page: Vec<PageResult>,
}

#[derive(Serialize)]
struct PageResult {
    page: u32,
    #[serde(flatten)]
    counts: Counts,
}

impl Results {
    pub(super) fn new(
        chapters: &[Chapter],
        measured: Vec<Measured>,
        config: &PipelineConfig,
    ) -> Self {
        let mut groups: Vec<(CorpusSplit, SourceLanguage, usize, Counts)> = Vec::new();
        for (chapter, measured) in chapters.iter().zip(&measured) {
            let counts = total(&measured.pages);
            let known = groups.iter_mut().find(|(split, language, ..)| {
                (*split, *language) == (chapter.split(), chapter.language)
            });
            match known {
                Some((_, _, chapters, sum)) => {
                    *chapters += 1;
                    sum.combine(&counts);
                }
                None => groups.push((chapter.split(), chapter.language, 1, counts)),
            }
        }
        let languages = groups.iter().map(|(_, language, ..)| *language);
        let configuration = Configuration {
            detection: config.detection().identity().into_iter().collect(),
            text_mask_version: config.text_mask_version().to_owned(),
            reading_order_version: config.reading_order_version().to_owned(),
            ocr: languages
                .filter_map(|language| {
                    Some((language.tag(), config.ocr_reader(language)?.to_owned()))
                })
                .collect(),
            stage_versions: STAGES
                .into_iter()
                .filter_map(|stage| {
                    Some((stage_name(stage), config.version(stage)?.version.clone()))
                })
                .collect(),
        };
        Self {
            format_version: FORMAT_VERSION,
            musubi_version: env!("CARGO_PKG_VERSION"),
            configuration,
            groups: groups
                .into_iter()
                .map(|(split, language, chapters, counts)| Group {
                    split,
                    source_language: language.tag(),
                    chapters,
                    outcomes: counts.outcomes(language == SourceLanguage::Japanese),
                    counts,
                })
                .collect(),
            chapters: chapters
                .iter()
                .zip(measured)
                .map(|(chapter, measured)| ChapterResult {
                    alias: chapter.alias().to_owned(),
                    split: chapter.split(),
                    source_language: chapter.language.tag(),
                    sample: chapter.corpus.sample.to_hex(),
                    pages: chapter.corpus.pages.len(),
                    measured_pages: measured.pages.len(),
                    seconds: measured.elapsed.as_secs_f64(),
                    by_page: measured
                        .pages
                        .into_iter()
                        .map(|(page, counts)| PageResult { page, counts })
                        .collect(),
                })
                .collect(),
        }
    }

    pub(super) fn failed_units(&self) -> u64 {
        self.groups
            .iter()
            .flat_map(|group| {
                let counts = &group.counts;
                let units = counts.failed_units.values();
                units.chain(counts.failed_units_with_reference_boxes.values())
            })
            .sum()
    }

    pub(super) fn save(&self, path: &Path) -> Result<(), CommandError> {
        write_json(path, self).map_err(|error| BenchError::SaveReport { kind: error.kind() }.into())
    }

    pub(super) fn show(&self, session: &mut Session<'_>) {
        for group in &self.groups {
            let language = match group.source_language {
                "ja" => "japonés",
                "en" => "inglés",
                other => other,
            };
            session.inform(format_args!(
                "\n{} en {language}: {}, {} y {}.",
                split_label(group.split),
                count(group.chapters, "capítulo", "capítulos"),
                count(group.counts.pages as usize, "página", "páginas"),
                count(
                    group.counts.detection.references as usize,
                    "texto",
                    "textos"
                ),
            ));
            for outcome in &group.outcomes {
                session.inform(format_args!("  {}", line(outcome)));
            }
        }
    }
}

/// `Detección, cobertura: 97,50 % (39 de 40). Objetivo: al menos 95 %. Alcanzado.`
fn line(outcome: &Outcome) -> String {
    let Some(value) = outcome.value else {
        return format!("{}: sin datos.", outcome.label);
    };
    // Redondeado siempre en contra: 94,999 % no puede parecer un 95.
    let is_error = outcome.at_most.is_some();
    let mut line = format!("{}: {}", outcome.label, percent(value, is_error));
    line += &if outcome.is_mean {
        format!(" (media de {})", outcome.denominator)
    } else {
        format!(" ({} de {})", outcome.numerator, outcome.denominator)
    };
    let target = outcome
        .at_least
        .map(|target| ("al menos", target))
        .or(outcome.at_most.map(|target| ("como máximo", target)));
    if let Some((bound, target)) = target {
        let verdict = if outcome.met == Some(true) {
            "Alcanzado"
        } else {
            "No alcanzado"
        };
        line += &format!(". Objetivo: {bound} {:.0} %. {verdict}", target * 100.0);
    }
    line + "."
}

/// Con dos decimales, hacia arriba o hacia abajo.
fn percent(value: f64, up: bool) -> String {
    // El margen absorbe el error de la división: 0,29 × 10 000 no llega a 2900.
    let hundredths = if up {
        (value * 10_000.0 - 1e-7).ceil().abs()
    } else {
        (value * 10_000.0 + 1e-7).floor()
    };
    format!("{:.2} %", hundredths / 100.0).replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mean_is_not_shown_as_a_count() {
        let mut counts = Counts::default();
        counts.balloons.references = 2;
        // Un globo perfecto y otro perdido: la suma es un número entero.
        counts.balloons.iou_sum = 1.0;
        counts.detection.references = 2;
        counts.detection.matched = 1;
        let lines: Vec<String> = counts.outcomes(true).iter().map(line).collect();
        for expected in [
            "Detección, cobertura: 50,00 % (1 de 2). Objetivo: al menos 95 %. No alcanzado.",
            "Detección, precisión: sin datos.",
            "Forma del globo: 50,00 % (media de 2). Objetivo: al menos 85 %. No alcanzado.",
        ] {
            assert!(lines.iter().any(|line| line == expected), "{lines:?}");
        }
    }

    #[test]
    fn a_value_below_its_target_never_looks_like_it() {
        assert_eq!(percent(0.949_999, false), "94,99 %");
        assert_eq!(percent(0.100_001, true), "10,01 %");
        for up in [false, true] {
            assert_eq!(percent(0.95, up), "95,00 %");
            assert_eq!(percent(0.29, up), "29,00 %");
            assert_eq!(percent(0.1, up), "10,00 %");
            assert_eq!(percent(1.0, up), "100,00 %");
            assert_eq!(percent(0.0, up), "0,00 %");
        }
    }
}
