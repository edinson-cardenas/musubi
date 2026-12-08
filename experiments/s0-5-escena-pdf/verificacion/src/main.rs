//! S0.5: checks PDF adapters against the shared scene of `escena`.
//!
//! Usage: `musubi-s0-5-check <workdir> <spec>...`, where `<workdir>` holds
//! `fonts/` and `evidence/` and each spec is one of:
//!
//! * `stem`: `evidence/<stem>.pdf` must pass every gating check;
//! * `stem==check,check`: a control that must fail exactly the named checks.
//!
//! A structural error is never an expected result.
//!
//! The working directory must lie under the repository's `target/`, and a
//! stem may only contain ASCII letters, digits, `.`, `_` and `-`.
//!
//! Tolerance (decision of 2026-12-03): 1 px inclusive at the scene DPI on the
//! geometry read from the content stream. The ink comparison between the two
//! rasterizers is a coarse guard with a 2 px neighbourhood that catches wrong
//! or missing glyphs; its 1 px counts are reported only.
//!
//! For each PDF it renders the page with hayro at the scene DPI, interprets
//! the content stream with lopdf, maps every glyph back to the embedded font
//! program and compares glyphs, ink and extracted text with the scene. Text is
//! also extracted with xpdf `pdftotext` (`PDFTOTEXT` overrides the command).
//!
//! The interpreter covers what the adapters write: q/Q, cm, BT/ET, Tm, Td, Tf,
//! Tc, Tr, Tj and TJ with two-byte Identity-H codes, marked content with
//! ActualText, and image XObjects. `Tw` is ignored (it only affects code 32
//! in one-byte encodings) and `Tz`/`Ts` are accepted only at their neutral
//! values. Any other text operator, a form XObject, an ExtGState font, a
//! render mode other than 0, a CropBox, Rotate or UserUnit (on the page or
//! inherited), operands of the wrong number or type, unbalanced q/Q, BT/ET or
//! marked content, or content that does not parse to the end is an error,
//! never a silent pass. A glyph count or face sequence that differs from the
//! scene is a structural error too. Inside ActualText the outermost span wins
//! and nested spans are ignored.
//! Use it only on PDFs written by the spikes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

const FONT_FILES: [&str; 2] = ["Lato-Regular.ttf", "NotoSansSymbols2-Regular.ttf"];
/// SHA-256 of Lato Regular 2.015 and Noto Sans Symbols 2 2.008 (OFL 1.1).
const FONT_SHA256: [&str; 2] = [
    "d636e4683231f931eda222d588e944d082bfd3bdba02f928bee461c0f185b251",
    "7d5fb73b7ca67a6798101741f5d280a3d016a56a197afcd4199dbb57b4b82a21",
];
const FALLBACK: char = '⏳';
const TOLERANCE_PX: f64 = 1.0;
/// Floating-point slack on the geometric tolerance, so an exact 1 px passes.
const GEOMETRY_EPSILON_PX: f64 = 1e-3;
/// Neighbourhood (Chebyshev radius) of the ink guard between rasterizers.
const INK_GUARD_PX: i64 = 2;
/// A pixel is ink when it moved from the art at least this fraction of the
/// distance between the art and the ink colour (half coverage).
const INK_COVERAGE: f64 = 0.5;

type Error = Box<dyn std::error::Error>;
type Matrix = [f64; 6];
type Image = ([u32; 2], Vec<[u8; 3]>);
type Pixels = HashSet<(i64, i64)>;
/// Page fonts by resource name.
type FontTable = Vec<(Vec<u8>, PdfFont)>;

#[derive(Deserialize)]
struct Scene {
    width: u32,
    height: u32,
    dpi: f64,
    ink: [u8; 3],
    font_sha256: Vec<String>,
    balloon_text: String,
    min_font_px: i32,
    overflow_cases: Vec<OverflowCase>,
    lines: Vec<SceneLine>,
}

#[derive(Deserialize, Serialize)]
struct OverflowCase {
    name: String,
    characters: usize,
    fitted_font_px: Option<i32>,
    incident: Option<String>,
}

#[derive(Deserialize)]
struct SceneLine {
    logical: String,
    origin: [f64; 2],
    degrees: f64,
    width: f64,
    glyphs: Vec<SceneGlyph>,
}

#[derive(Deserialize)]
struct SceneGlyph {
    face: usize,
    gid: u16,
    logical: String,
    x: f64,
    y: f64,
    size: f64,
}

/// A glyph as drawn by the PDF, in scene pixels (top-left origin).
struct PdfGlyph {
    font: usize,
    face: usize,
    gid: u16,
    logical: String,
    /// Index of the enclosing marked-content span with ActualText, if any.
    actual_text: Option<usize>,
    x: f64,
    y: f64,
    /// Font size along the text x and y axes, in scene pixels.
    size: f64,
    y_size: f64,
    /// Cosine of the angle between the axes (0 when orthogonal).
    skew: f64,
    mirrored: bool,
    degrees: f64,
}

#[derive(Serialize)]
struct FontEvidence {
    resource: String,
    base_font: String,
    embedded_postscript_name: Option<String>,
    face_file: &'static str,
    encoding: String,
    subtype: String,
    cid_to_gid: &'static str,
    embedded_bytes: usize,
    source_glyph_count: u16,
    embedded_glyph_count: u16,
    subset: bool,
}

#[derive(Serialize)]
struct LineEvidence {
    logical: String,
    rotation_degrees: f64,
    glyph_count: usize,
    max_origin_error_px: f64,
    max_size_error_px: f64,
    max_skew: f64,
    mirrored_glyphs: usize,
    /// False if any glyph measurement is NaN or infinite (`max` drops NaN).
    all_finite: bool,
    max_rotation_error_degrees: f64,
    max_rotation_endpoint_error_px: f64,
    preview_ink_pixels: usize,
    pdf_ink_pixels: usize,
    preview_bbox: [i64; 4],
    pdf_bbox: [i64; 4],
    max_bbox_error_px: i64,
    pixels_beyond_guard_preview_to_pdf: usize,
    pixels_beyond_guard_pdf_to_preview: usize,
    pixels_beyond_1px_each_axis_preview_to_pdf: usize,
    pixels_beyond_1px_each_axis_pdf_to_preview: usize,
    pixels_beyond_1px_radius_preview_to_pdf: usize,
    pixels_beyond_1px_radius_pdf_to_preview: usize,
}

#[derive(Serialize)]
struct Extraction {
    tool: String,
    version: String,
    binary_sha256: String,
    text: String,
    phrases_found: bool,
}

#[derive(Serialize)]
struct Report {
    adapter: String,
    pdf_bytes: usize,
    pdf_sha256: String,
    rasterizer: &'static str,
    ink_criterion: &'static str,
    dimensions_px: [u32; 2],
    dpi: f64,
    tolerance_px: f64,
    geometry_epsilon_px: f64,
    ink_guard_px: i64,
    fallback_codepoint: String,
    font_evidence: Vec<FontEvidence>,
    /// Gating checks; `false` entries are also listed in `failed_checks`.
    checks: BTreeMap<&'static str, bool>,
    failed_checks: Vec<&'static str>,
    /// Reported only, pending the choice of the normative extractor.
    xpdf_layout_phrases_found: bool,
    glyph_mismatches: Vec<String>,
    actual_text_spans: Vec<String>,
    lopdf_extracted_text: String,
    xpdf_raw: Extraction,
    xpdf_layout: Extraction,
    page_ink_pixels_preview: usize,
    page_ink_pixels_pdf: usize,
    page_pixels_beyond_guard_preview_to_pdf: usize,
    page_pixels_beyond_guard_pdf_to_preview: usize,
    page_pixels_beyond_1px_each_axis_preview_to_pdf: usize,
    page_pixels_beyond_1px_each_axis_pdf_to_preview: usize,
    line_measurements: Vec<LineEvidence>,
}

enum Expectation {
    Pass,
    FailExactly(Vec<String>),
}

/// The pdftotext binary used, resolved once to an absolute path.
struct Xpdf {
    path: PathBuf,
    version: String,
    sha256: String,
}

/// Rejects working directories outside the repository's ignored `target/`.
fn workdir(argument: &str) -> Result<PathBuf, Error> {
    let target = fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../target"))?;
    let path = fs::canonicalize(argument)?;
    if !path.starts_with(&target) {
        return Err(format!("{} is not under {}", path.display(), target.display()).into());
    }
    Ok(path)
}

fn valid_stem(stem: &str) -> bool {
    !stem.is_empty()
        && !stem.starts_with('.')
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `PDFTOTEXT` if set, otherwise the first `pdftotext` on `PATH`. The path is
/// resolved here so Windows never picks a copy next to this executable.
fn find_xpdf() -> Result<Xpdf, Error> {
    let path = match std::env::var_os("PDFTOTEXT") {
        Some(value) => PathBuf::from(value),
        None => std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .flat_map(|dir| [dir.join("pdftotext.exe"), dir.join("pdftotext")])
            .find(|candidate| candidate.is_file())
            .ok_or("pdftotext not found on PATH")?,
    };
    let path = fs::canonicalize(path)?;
    let output = Command::new(&path).arg("-v").output()?;
    let banner = [output.stdout, output.stderr].concat();
    let version = String::from_utf8_lossy(&banner)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    Ok(Xpdf {
        sha256: hex(&Sha256::digest(fs::read(&path)?)),
        path,
        version,
    })
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (root, specs) = args.split_first().ok_or("usage: <workdir> <spec>...")?;
    let root = workdir(root)?;
    let evidence = root.join("evidence");
    let scene: Scene = serde_json::from_slice(&fs::read(evidence.join("scene.json"))?)?;
    check_scene(&scene)?;
    let art = read_rgb(&evidence.join("art.png"))?;
    let preview = read_rgb(&evidence.join("preview.png"))?;
    if preview.0 != [scene.width, scene.height] || art.0 != preview.0 {
        return Err("art or preview size differs from the scene".into());
    }
    let sources = read_sources(&root.join("fonts"))?;
    let xpdf = find_xpdf()?;
    println!("pdftotext: {} (SHA-256 {})", xpdf.version, xpdf.sha256);
    let mut failures = Vec::new();
    for spec in specs {
        let (stem, expectation) = parse_spec(spec);
        if !valid_stem(stem) {
            eprintln!("{spec}: invalid stem");
            failures.push(spec.clone());
            continue;
        }
        let outcome = check(&evidence, &scene, &art, &preview, &sources, &xpdf, stem);
        let failed = |report: &Report| -> Vec<String> {
            report
                .failed_checks
                .iter()
                .map(|name| (*name).to_owned())
                .collect()
        };
        let mut satisfied = match (&outcome, &expectation) {
            (Ok(report), Expectation::Pass) => report.failed_checks.is_empty(),
            (Ok(report), Expectation::FailExactly(names)) => {
                let mut expected = names.clone();
                expected.sort();
                let mut actual = failed(report);
                actual.sort();
                expected == actual
            }
            (Err(_), _) => false,
        };
        match outcome {
            Ok(report) => {
                println!(
                    "{stem}: failed checks {:?}; xpdf layout phrases {}; {}",
                    report.failed_checks,
                    report.xpdf_layout_phrases_found,
                    if satisfied {
                        "as expected"
                    } else {
                        "UNEXPECTED"
                    },
                );
                let written = serde_json::to_vec_pretty(&report)
                    .map_err(Error::from)
                    .and_then(|json| {
                        fs::write(evidence.join(format!("{stem}-verification.json")), json)
                            .map_err(Error::from)
                    });
                if let Err(error) = written {
                    eprintln!("{stem}: cannot write the report: {error}");
                    satisfied = false;
                }
            }
            Err(error) => eprintln!("{stem}: error: {error}"),
        }
        if !satisfied {
            failures.push(stem.to_owned());
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("unexpected results: {}", failures.join(", ")).into())
    }
}

fn parse_spec(spec: &str) -> (&str, Expectation) {
    if let Some((stem, checks)) = spec.split_once("==") {
        let names = checks.split(',').map(str::to_owned).collect();
        (stem, Expectation::FailExactly(names))
    } else {
        (spec, Expectation::Pass)
    }
}

/// Properties of the scene itself, independent of any adapter.
fn check_scene(scene: &Scene) -> Result<(), Error> {
    if scene.font_sha256 != FONT_SHA256 {
        return Err("the scene was built with other fonts".into());
    }
    let (last, balloon) = scene.lines.split_last().ok_or("scene without lines")?;
    let joined: Vec<&str> = balloon.iter().map(|line| line.logical.as_str()).collect();
    if joined.join(" ") != scene.balloon_text || last.degrees == 0.0 {
        return Err("scene lines do not rebuild the balloon text and rotated label".into());
    }
    let expected = [
        ("exacto-al-minimo", Some(scene.min_font_px), None),
        ("un-caracter-de-mas", None, Some("Overflow")),
        ("palabra-sin-cortes", None, Some("Overflow")),
    ];
    let matches = scene.overflow_cases.len() == expected.len()
        && scene
            .overflow_cases
            .iter()
            .zip(expected)
            .all(|(case, (name, size, incident))| {
                case.name == name
                    && case.fitted_font_px == size
                    && case.incident.as_deref() == incident
            });
    if !matches || scene.overflow_cases[1].characters != scene.overflow_cases[0].characters + 1 {
        return Err("overflow edge cases differ from the expected results".into());
    }
    Ok(())
}

struct SourceFont {
    bytes: Vec<u8>,
    postscript_name: String,
}

fn read_sources(dir: &Path) -> Result<Vec<SourceFont>, Error> {
    FONT_FILES
        .iter()
        .zip(FONT_SHA256)
        .map(|(name, expected)| {
            let bytes = fs::read(dir.join(name))?;
            let actual = hex(&Sha256::digest(&bytes));
            if actual != expected {
                return Err(format!("{name}: SHA-256 {actual}, expected {expected}").into());
            }
            let postscript_name =
                postscript_name(&Face::parse(&bytes, 0)?).ok_or("source font without name")?;
            Ok(SourceFont {
                bytes,
                postscript_name,
            })
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn postscript_name(face: &Face) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|name| name.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .find_map(|name| name.to_string())
}

fn check(
    evidence: &Path,
    scene: &Scene,
    art: &Image,
    preview: &Image,
    sources: &[SourceFont],
    xpdf_binary: &Xpdf,
    stem: &str,
) -> Result<Report, Error> {
    let pdf_path = evidence.join(format!("{stem}.pdf"));
    let bytes = fs::read(&pdf_path)?;
    let pt = 72.0 / scene.dpi;
    let mut checks = BTreeMap::new();

    // 1. Raster with hayro.
    let raster = rasterize(&bytes, scene.dpi, [scene.width, scene.height])?;
    write_rgb(&evidence.join(format!("{stem}-raster.png")), &raster)?;

    // 2. Page, fonts and their programs.
    let document = Document::load_mem(&bytes)?;
    let pages = document.get_pages();
    let page_id = *pages
        .get(&1)
        .filter(|_| pages.len() == 1)
        .ok_or("expected one page")?;
    let page = document.get_dictionary(page_id)?;
    let media_box = numbers(
        page.get(b"MediaBox")
            .map_err(|_| "MediaBox must be on the page")?
            .as_array()?,
        4,
    )?;
    if let Ok(crop) = page.get(b"CropBox")
        && numbers(crop.as_array()?, 4)? != media_box
    {
        return Err("CropBox differs from MediaBox".into());
    }
    if page
        .get(b"Rotate")
        .is_ok_and(|value| value.as_i64().ok() != Some(0))
    {
        return Err("page rotation is not handled".into());
    }
    if page
        .get(b"UserUnit")
        .is_ok_and(|value| value.as_float().ok() != Some(1.0))
    {
        return Err("UserUnit is not handled".into());
    }
    // CropBox, Rotate and UserUnit are inheritable: none may sit on an ancestor.
    let mut parent = page.get(b"Parent").ok();
    let mut visited = HashSet::new();
    while let Some(reference) = parent {
        let id = reference.as_reference()?;
        if !visited.insert(id) {
            return Err("cyclic /Parent chain".into());
        }
        let node = document.get_dictionary(id)?;
        for key in [&b"CropBox"[..], b"Rotate", b"UserUnit"] {
            if node.has(key) {
                return Err(
                    format!("inherited {} is not handled", String::from_utf8_lossy(key)).into(),
                );
            }
        }
        parent = node.get(b"Parent").ok();
    }
    let page_height_pt = media_box[3] - media_box[1];
    if ((media_box[2] - media_box[0]) - f64::from(scene.width) * pt).abs() > 0.001
        || (page_height_pt - f64::from(scene.height) * pt).abs() > 0.001
    {
        return Err("page size differs from the scene".into());
    }
    let (fonts, font_evidence, identity) = read_fonts(&document, page_id, sources)?;
    checks.insert("font_identity", identity);
    checks.insert("subsetting", font_evidence.iter().all(|font| font.subset));

    // 3. Glyphs from the content stream.
    // Read the content streams directly: `get_page_content` hides errors.
    let contents = match document.dereference(page.get(b"Contents")?)?.1 {
        Object::Array(parts) => parts.clone(),
        _ => vec![page.get(b"Contents")?.clone()],
    };
    let mut stream = Vec::new();
    for part in &contents {
        stream.extend(stream_bytes(&document, part)?);
        stream.push(b'\n');
    }
    // `decode_strict` rejects trailing input that `decode` would drop.
    let content = Content::decode_strict(&stream)?;
    let resources = page_resources(&document, page)?;
    let space = Space {
        pt,
        origin: [media_box[0], media_box[1]],
        height_pt: page_height_pt,
    };
    let (glyphs, spans) = interpret(&content, &fonts, &resources, &space)?;

    // 4. Glyph by glyph against the scene.
    let expected: Vec<&SceneGlyph> = scene.lines.iter().flat_map(|line| &line.glyphs).collect();
    let mut mismatches = Vec::new();
    let sequence = glyphs.len() == expected.len()
        && glyphs
            .iter()
            .zip(&expected)
            .all(|(drawn, glyph)| drawn.face == glyph.face);
    if !sequence {
        return Err(format!(
            "{} glyphs in the PDF, {} in the scene, or a face differs",
            glyphs.len(),
            expected.len()
        )
        .into());
    }
    // Inside an ActualText span the span's text is what extraction yields, so
    // it must equal the scene text of the glyphs it encloses, whatever their
    // ToUnicode says; outside a span ToUnicode must match (decisions of
    // 2026-12-03). A span that encloses no glyph would add unchecked text.
    let mut span_text = vec![None::<String>; spans.len()];
    for (drawn, glyph) in glyphs.iter().zip(&expected) {
        if let Some(span) = drawn.actual_text {
            span_text[span]
                .get_or_insert_with(String::new)
                .push_str(&glyph.logical);
        }
    }
    let mut outlines_match = true;
    let mut unicode_match = true;
    for (span, text) in spans.iter().zip(&span_text) {
        if text.as_deref() != Some(span.as_str()) {
            unicode_match = false;
            mismatches.push(format!(
                "ActualText {span:?} encloses scene text {:?}",
                text.as_deref().unwrap_or("(no glyph)")
            ));
        }
    }
    for (index, (drawn, glyph)) in glyphs.iter().zip(&expected).enumerate() {
        let embedded = Face::parse(&fonts[drawn.font].1.program, 0)?;
        let source = Face::parse(&sources[glyph.face].bytes, 0)?;
        let same_glyph = drawn.gid < embedded.number_of_glyphs()
            && embedded.units_per_em() == source.units_per_em()
            && embedded.glyph_hor_advance(GlyphId(drawn.gid))
                == source.glyph_hor_advance(GlyphId(glyph.gid))
            && outline(&embedded, drawn.gid) == outline(&source, glyph.gid);
        if !same_glyph {
            outlines_match = false;
            mismatches.push(format!(
                "glyph {index} {:?}: embedded GID {} does not match source GID {}",
                glyph.logical, drawn.gid, glyph.gid
            ));
        }
        if drawn.actual_text.is_none() && drawn.logical != glyph.logical {
            unicode_match = false;
            mismatches.push(format!(
                "glyph {index}: ToUnicode {:?}, scene {:?}, no matching ActualText",
                drawn.logical, glyph.logical
            ));
        }
    }
    checks.insert("glyph_outline", outlines_match);
    checks.insert("unicode_per_glyph", unicode_match);

    // 5. Geometry and ink per line, then the whole page.
    let ink_art = |image: &Image| ink(image, art, scene.ink);
    let (reference, rendered) = (ink_art(preview), ink_art(&raster));
    let mut line_measurements = Vec::new();
    let mut offset = 0;
    for line in &scene.lines {
        let drawn = &glyphs[offset..offset + line.glyphs.len()];
        offset += line.glyphs.len();
        line_measurements.push(measure_line(line, drawn, &reference, &rendered)?);
    }
    let limit = TOLERANCE_PX + GEOMETRY_EPSILON_PX;
    checks.insert(
        "geometry",
        line_measurements.iter().all(|line| {
            line.all_finite
                && line.max_origin_error_px <= limit
                && line.max_size_error_px <= 0.01
                && line.max_skew <= 1e-4
                && line.mirrored_glyphs == 0
                && line.max_rotation_endpoint_error_px <= limit
        }),
    );
    checks.insert(
        "ink_lines",
        line_measurements.iter().all(|line| {
            line.max_bbox_error_px <= INK_GUARD_PX
                && line.pixels_beyond_guard_preview_to_pdf == 0
                && line.pixels_beyond_guard_pdf_to_preview == 0
        }),
    );
    let page_guard = [
        outside(&reference, &rendered, INK_GUARD_PX, true),
        outside(&rendered, &reference, INK_GUARD_PX, true),
    ];
    let page_preview_to_pdf = outside(&reference, &rendered, 1, true);
    let page_pdf_to_preview = outside(&rendered, &reference, 1, true);
    checks.insert("ink_page", page_guard == [0, 0]);

    // 6. Text extraction: lopdf in stream order, xpdf in raw and layout order.
    let lopdf_extracted_text = document.extract_text(&[1])?;
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let all_lines: String = scene
        .lines
        .iter()
        .map(|line| compact(&line.logical))
        .collect();
    checks.insert(
        "lopdf_character_order",
        compact(&lopdf_extracted_text) == all_lines,
    );
    let mut phrases = vec![scene.balloon_text.as_str()];
    phrases.extend(scene.lines.iter().map(|line| line.logical.as_str()));
    let xpdf_raw = xpdf(xpdf_binary, &pdf_path, true, &phrases)?;
    let xpdf_layout = xpdf(xpdf_binary, &pdf_path, false, &phrases)?;
    checks.insert("xpdf_raw_phrases", xpdf_raw.phrases_found);

    let failed_checks = checks
        .iter()
        .filter(|(_, passed)| !**passed)
        .map(|(name, _)| *name)
        .collect();
    Ok(Report {
        adapter: stem.to_owned(),
        pdf_bytes: bytes.len(),
        pdf_sha256: hex(&Sha256::digest(&bytes)),
        rasterizer: "hayro 0.9.0 (vello_cpu), unhinted, scene-sized pixmap, white background",
        ink_criterion: "distance from art.png >= 0.5 x distance between art and ink colour",
        dimensions_px: raster.0,
        dpi: scene.dpi,
        tolerance_px: TOLERANCE_PX,
        geometry_epsilon_px: GEOMETRY_EPSILON_PX,
        ink_guard_px: INK_GUARD_PX,
        fallback_codepoint: format!("U+{:04X}", FALLBACK as u32),
        font_evidence,
        checks,
        failed_checks,
        xpdf_layout_phrases_found: xpdf_layout.phrases_found,
        glyph_mismatches: mismatches,
        actual_text_spans: spans,
        lopdf_extracted_text,
        xpdf_raw,
        xpdf_layout,
        page_ink_pixels_preview: reference.len(),
        page_ink_pixels_pdf: rendered.len(),
        page_pixels_beyond_guard_preview_to_pdf: page_guard[0],
        page_pixels_beyond_guard_pdf_to_preview: page_guard[1],
        page_pixels_beyond_1px_each_axis_preview_to_pdf: page_preview_to_pdf,
        page_pixels_beyond_1px_each_axis_pdf_to_preview: page_pdf_to_preview,
        line_measurements,
    })
}

fn measure_line(
    line: &SceneLine,
    drawn: &[PdfGlyph],
    reference: &Pixels,
    rendered: &Pixels,
) -> Result<LineEvidence, Error> {
    let (sin, cos) = line.degrees.to_radians().sin_cos();
    let mut origin_error: f64 = 0.0;
    let mut size_error: f64 = 0.0;
    let mut skew: f64 = 0.0;
    let mut rotation_error: f64 = 0.0;
    let mut all_finite = true;
    for (glyph, pdf) in line.glyphs.iter().zip(drawn) {
        all_finite &= [pdf.x, pdf.y, pdf.size, pdf.y_size, pdf.skew, pdf.degrees]
            .iter()
            .all(|value| value.is_finite());
        let x = line.origin[0] + cos * glyph.x - sin * glyph.y;
        let y = line.origin[1] + sin * glyph.x + cos * glyph.y;
        origin_error = origin_error.max((pdf.x - x).hypot(pdf.y - y));
        size_error = size_error
            .max((pdf.size - glyph.size).abs())
            .max((pdf.y_size - glyph.size).abs());
        skew = skew.max(pdf.skew.abs());
        rotation_error = rotation_error.max((pdf.degrees - line.degrees).abs());
    }
    let reference = in_line_box(reference, line);
    let rendered = in_line_box(rendered, line);
    let (preview_bbox, pdf_bbox) = (
        bounds(&reference).ok_or_else(|| format!("no preview ink for {:?}", line.logical))?,
        bounds(&rendered).ok_or_else(|| format!("no PDF ink for {:?}", line.logical))?,
    );
    Ok(LineEvidence {
        logical: line.logical.clone(),
        rotation_degrees: line.degrees,
        glyph_count: line.glyphs.len(),
        max_origin_error_px: origin_error,
        max_size_error_px: size_error,
        max_skew: skew,
        mirrored_glyphs: drawn.iter().filter(|glyph| glyph.mirrored).count(),
        all_finite,
        max_rotation_error_degrees: rotation_error,
        max_rotation_endpoint_error_px: rotation_error.to_radians() * line.width,
        preview_ink_pixels: reference.len(),
        pdf_ink_pixels: rendered.len(),
        preview_bbox,
        pdf_bbox,
        max_bbox_error_px: preview_bbox
            .iter()
            .zip(pdf_bbox)
            .map(|(a, b)| (a - b).abs())
            .max()
            .unwrap_or(0),
        pixels_beyond_guard_preview_to_pdf: outside(&reference, &rendered, INK_GUARD_PX, true),
        pixels_beyond_guard_pdf_to_preview: outside(&rendered, &reference, INK_GUARD_PX, true),
        pixels_beyond_1px_each_axis_preview_to_pdf: outside(&reference, &rendered, 1, true),
        pixels_beyond_1px_each_axis_pdf_to_preview: outside(&rendered, &reference, 1, true),
        pixels_beyond_1px_radius_preview_to_pdf: outside(&reference, &rendered, 1, false),
        pixels_beyond_1px_radius_pdf_to_preview: outside(&rendered, &reference, 1, false),
    })
}

fn xpdf(binary: &Xpdf, pdf: &Path, raw: bool, phrases: &[&str]) -> Result<Extraction, Error> {
    let program = binary.path.display();
    let mut command = Command::new(&binary.path);
    command.args(["-enc", "UTF-8"]);
    if raw {
        command.arg("-raw");
    }
    let output = command.arg(pdf).arg("-").output()?;
    if !output.status.success() {
        return Err(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let text = String::from_utf8(output.stdout)?;
    let normalise = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
    let haystack = normalise(&text);
    Ok(Extraction {
        tool: format!(
            "pdftotext -enc UTF-8{} <pdf> -",
            if raw { " -raw" } else { "" }
        ),
        version: binary.version.clone(),
        binary_sha256: binary.sha256.clone(),
        phrases_found: phrases
            .iter()
            .all(|phrase| haystack.contains(&normalise(phrase))),
        text,
    })
}

enum CidToGid {
    Identity,
    Map(Vec<u16>),
}

struct PdfFont {
    face: usize,
    to_unicode: BTreeMap<u32, String>,
    /// Advance per CID in thousandths of the font size (`/W`, `/DW`).
    widths: BTreeMap<u32, f64>,
    default_width: f64,
    cid_to_gid: CidToGid,
    program: Vec<u8>,
}

impl PdfFont {
    fn width(&self, cid: u32) -> f64 {
        self.widths.get(&cid).copied().unwrap_or(self.default_width)
    }

    fn gid(&self, cid: u32) -> Result<u16, Error> {
        match &self.cid_to_gid {
            CidToGid::Identity => Ok(u16::try_from(cid)?),
            CidToGid::Map(map) => map
                .get(cid as usize)
                .copied()
                .ok_or_else(|| format!("CID {cid} outside CIDToGIDMap").into()),
        }
    }
}

fn dictionary<'a>(document: &'a Document, object: &'a Object) -> Result<&'a Dictionary, Error> {
    Ok(document.dereference(object)?.1.as_dict()?)
}

fn read_widths(
    document: &Document,
    descendant: &Dictionary,
) -> Result<(BTreeMap<u32, f64>, f64), Error> {
    let default_width = match descendant.get(b"DW") {
        Ok(value) => f64::from(document.dereference(value)?.1.as_float()?),
        Err(_) => 1000.0,
    };
    let mut widths = BTreeMap::new();
    if let Ok(value) = descendant.get(b"W") {
        let items = document.dereference(value)?.1.as_array()?;
        let item = |index: usize| items.get(index).ok_or("truncated /W array");
        let mut index = 0;
        while index < items.len() {
            let first = u32::try_from(item(index)?.as_i64()?)?;
            match document.dereference(item(index + 1)?)?.1 {
                Object::Array(list) => {
                    for (offset, width) in (first..).zip(list) {
                        widths.insert(offset, f64::from(width.as_float()?));
                    }
                    index += 2;
                }
                _ => {
                    let last = u32::try_from(item(index + 1)?.as_i64()?)?;
                    let width = f64::from(item(index + 2)?.as_float()?);
                    for cid in first..=last {
                        widths.insert(cid, width);
                    }
                    index += 3;
                }
            }
        }
    }
    Ok((widths, default_width))
}

/// Reads every page font. The face is identified by name (the `BaseFont`
/// without its subset tag, or the PostScript name inside the program), never
/// by the ToUnicode content.
fn read_fonts(
    document: &Document,
    page_id: lopdf::ObjectId,
    sources: &[SourceFont],
) -> Result<(FontTable, Vec<FontEvidence>, bool), Error> {
    let mut fonts = Vec::new();
    let mut evidence_list = Vec::new();
    let mut identity = true;
    let mut faces = HashSet::new();
    for (name, font) in document.get_page_fonts(page_id)? {
        if font.get(b"Subtype")?.as_name()? != b"Type0" {
            return Err(format!("font {} is not Type0", lossy(&name)).into());
        }
        let encoding = lossy(font.get(b"Encoding")?.as_name()?);
        let base_font = lossy(font.get(b"BaseFont")?.as_name()?);
        let to_unicode = parse_cmap(&stream_bytes(document, font.get(b"ToUnicode")?)?)?;
        let descendants = font.get(b"DescendantFonts")?.as_array()?;
        let descendant = dictionary(document, descendants.first().ok_or("no descendant")?)?;
        let subtype = lossy(descendant.get(b"Subtype")?.as_name()?);
        let descriptor = dictionary(document, descendant.get(b"FontDescriptor")?)?;
        let program = stream_bytes(document, descriptor.get(b"FontFile2")?)?;
        let embedded = Face::parse(&program, 0)?;
        let embedded_name = postscript_name(&embedded);
        let untagged = match base_font.split_once('+') {
            Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => {
                rest
            }
            _ => base_font.as_str(),
        };
        let face = sources
            .iter()
            .position(|source| source.postscript_name == untagged)
            .or_else(|| {
                sources
                    .iter()
                    .position(|source| Some(&source.postscript_name) == embedded_name.as_ref())
            })
            .ok_or_else(|| format!("font {base_font} matches no source font"))?;
        let (cid_to_gid, map_label) = match descendant.get(b"CIDToGIDMap") {
            Err(_) => (CidToGid::Identity, "Identity (default)"),
            Ok(Object::Name(value)) if value == b"Identity" => (CidToGid::Identity, "Identity"),
            Ok(object) => {
                let bytes = stream_bytes(document, object)?;
                let (pairs, rest) = bytes.as_chunks::<2>();
                if !rest.is_empty() {
                    return Err("CIDToGIDMap with an odd length".into());
                }
                let map = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
                (CidToGid::Map(map), "stream")
            }
        };
        identity &= encoding == "Identity-H" && subtype == "CIDFontType2";
        let source_glyphs = Face::parse(&sources[face].bytes, 0)?.number_of_glyphs();
        faces.insert(face);
        evidence_list.push(FontEvidence {
            resource: lossy(&name),
            base_font: base_font.clone(),
            embedded_postscript_name: embedded_name,
            face_file: FONT_FILES[face],
            encoding,
            subtype,
            cid_to_gid: map_label,
            embedded_bytes: program.len(),
            source_glyph_count: source_glyphs,
            embedded_glyph_count: embedded.number_of_glyphs(),
            subset: embedded.number_of_glyphs() < source_glyphs,
        });
        let (widths, default_width) = read_widths(document, descendant)?;
        fonts.push((
            name,
            PdfFont {
                face,
                to_unicode,
                widths,
                default_width,
                cid_to_gid,
                program,
            },
        ));
    }
    if faces != HashSet::from([0, 1]) {
        return Err("both the main and the fallback face must be used".into());
    }
    Ok((fonts, evidence_list, identity))
}

/// Outline segments of a glyph, to compare an embedded program with its
/// source. `None` for glyphs without an outline, such as the space.
fn outline(face: &Face, gid: u16) -> Option<Vec<[f32; 7]>> {
    struct Segments(Vec<[f32; 7]>);
    impl OutlineBuilder for Segments {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push([0.0, x, y, 0.0, 0.0, 0.0, 0.0]);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push([1.0, x, y, 0.0, 0.0, 0.0, 0.0]);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.push([2.0, x1, y1, x, y, 0.0, 0.0]);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.push([3.0, x1, y1, x2, y2, x, y]);
        }
        fn close(&mut self) {
            self.0.push([4.0; 7]);
        }
    }
    let mut segments = Segments(Vec::new());
    face.outline_glyph(GlyphId(gid), &mut segments)?;
    Some(segments.0)
}

fn stream_bytes(document: &Document, object: &Object) -> Result<Vec<u8>, Error> {
    let stream = document.dereference(object)?.1.as_stream()?;
    if stream.dict.get(b"Filter").is_ok() {
        Ok(stream.decompressed_content()?)
    } else {
        Ok(stream.content.clone())
    }
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Parses the bfchar and bfrange sections of a ToUnicode CMap.
fn parse_cmap(source: &[u8]) -> Result<BTreeMap<u32, String>, Error> {
    let text = String::from_utf8_lossy(source);
    let mut map = BTreeMap::new();
    let hex = |value: &str| -> Result<Vec<u8>, Error> {
        let value = value.trim_matches(|c| c == '<' || c == '>').as_bytes();
        let (pairs, rest) = value.as_chunks::<2>();
        if !rest.is_empty() || !value.iter().all(u8::is_ascii_hexdigit) {
            return Err("malformed hex string in ToUnicode".into());
        }
        pairs
            .iter()
            .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
            .collect()
    };
    let code = |bytes: &[u8]| bytes.iter().fold(0u32, |acc, b| acc << 8 | u32::from(*b));
    for section in text.split("beginbfchar").skip(1) {
        let body = section.split("endbfchar").next().unwrap_or_default();
        let tokens: Vec<&str> = body.split_whitespace().collect();
        for pair in tokens.as_chunks::<2>().0 {
            map.insert(code(&hex(pair[0])?), utf16be(&hex(pair[1])?)?);
        }
    }
    for section in text.split("beginbfrange").skip(1) {
        let body = section.split("endbfrange").next().unwrap_or_default();
        let tokens: Vec<&str> = body.split_whitespace().collect();
        for triple in tokens.as_chunks::<3>().0 {
            let (first, last) = (code(&hex(triple[0])?), code(&hex(triple[1])?));
            if triple[2].starts_with('[') {
                return Err("bfrange arrays are not supported by this check".into());
            }
            let start = hex(triple[2])?;
            let tail = start.len().checked_sub(1).ok_or("empty bfrange target")?;
            for (index, value) in (first..=last).enumerate() {
                // Only the last byte is incremented (ISO 32000-1, 9.10.3);
                // a range that would carry into the previous byte is rejected.
                let byte = u8::try_from(usize::from(start[tail]) + index)
                    .map_err(|_| "bfrange carries past its last byte")?;
                let mut bytes = start.clone();
                bytes[tail] = byte;
                map.insert(value, utf16be(&bytes)?);
            }
        }
    }
    // An empty map is reported by the per-glyph Unicode check.
    Ok(map)
}

fn utf16be(bytes: &[u8]) -> Result<String, Error> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return Err("UTF-16 text with an odd length".into());
    }
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    Ok(String::from_utf16(&units)?)
}

/// A PDF text string: UTF-16BE with a byte order mark, or PDFDocEncoding,
/// read here as Latin-1 (enough for the ASCII and Spanish text of the tests).
fn text_string(bytes: &[u8]) -> Result<String, Error> {
    match bytes.strip_prefix(&[0xFE, 0xFF]) {
        Some(rest) => utf16be(rest),
        None => Ok(bytes.iter().map(|&b| char::from(b)).collect()),
    }
}

/// ActualText of a marked-content property list, if any.
fn actual_text(properties: &Dictionary) -> Result<Option<String>, Error> {
    match properties.get(b"ActualText") {
        Ok(Object::String(bytes, _)) => Ok(Some(text_string(bytes)?)),
        Ok(_) => Err("ActualText is not a string".into()),
        Err(_) => Ok(None),
    }
}

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// Exactly `count` numeric operands.
fn numbers(operands: &[Object], count: usize) -> Result<Vec<f64>, Error> {
    if operands.len() != count {
        return Err(format!("expected {count} operands, got {}", operands.len()).into());
    }
    operands
        .iter()
        .map(|value| Ok(f64::from(value.as_float()?)))
        .collect()
}

fn matrix(operands: &[Object]) -> Result<Matrix, Error> {
    let m = numbers(operands, 6)?;
    Ok([m[0], m[1], m[2], m[3], m[4], m[5]])
}

/// XObject subtypes and ExtGState dictionaries that set a font, by name.
struct PageResources {
    xobjects: HashMap<Vec<u8>, Vec<u8>>,
    font_states: HashSet<Vec<u8>>,
    /// ActualText of named marked-content property lists.
    properties: HashMap<Vec<u8>, Option<String>>,
}

fn page_resources(document: &Document, page: &Dictionary) -> Result<PageResources, Error> {
    let resources = dictionary(document, page.get(b"Resources")?)?;
    let mut xobjects = HashMap::new();
    if let Ok(object) = resources.get(b"XObject") {
        for (name, value) in dictionary(document, object)? {
            let stream = document.dereference(value)?.1.as_stream()?;
            xobjects.insert(
                name.clone(),
                stream.dict.get(b"Subtype")?.as_name()?.to_vec(),
            );
        }
    }
    let mut font_states = HashSet::new();
    if let Ok(object) = resources.get(b"ExtGState") {
        for (name, value) in dictionary(document, object)? {
            if dictionary(document, value)?.get(b"Font").is_ok() {
                font_states.insert(name.clone());
            }
        }
    }
    let mut properties = HashMap::new();
    if let Ok(object) = resources.get(b"Properties") {
        for (name, value) in dictionary(document, object)? {
            properties.insert(name.clone(), actual_text(dictionary(document, value)?)?);
        }
    }
    Ok(PageResources {
        xobjects,
        font_states,
        properties,
    })
}

/// Page geometry: points per scene pixel and the MediaBox.
struct Space {
    pt: f64,
    origin: [f64; 2],
    height_pt: f64,
}

/// Graphics state that affects text: saved and restored by q/Q.
#[derive(Clone, Copy)]
struct State {
    ctm: Matrix,
    font: Option<(usize, f64)>,
    char_spacing: f64,
    render_mode: i64,
}

/// Walks the content stream and returns one entry per shown glyph. Glyphs
/// inside a show advance by their `/W` width, the character spacing and the
/// TJ adjustments.
fn interpret(
    content: &Content,
    fonts: &[(Vec<u8>, PdfFont)],
    resources: &PageResources,
    space: &Space,
) -> Result<(Vec<PdfGlyph>, Vec<String>), Error> {
    const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut stack = Vec::new();
    // Open marked-content sequences; `Some(index)` for those with ActualText.
    let mut marked: Vec<Option<usize>> = Vec::new();
    let mut spans = Vec::new();
    let mut state = State {
        ctm: IDENTITY,
        font: None,
        char_spacing: 0.0,
        render_mode: 0,
    };
    let (mut tm, mut tlm) = (IDENTITY, IDENTITY);
    let mut in_text = false;
    let mut glyphs = Vec::new();
    for operation in &content.operations {
        let operands = &operation.operands;
        let operator = operation.operator.as_str();
        if matches!(operator, "Tm" | "Td" | "Tj" | "TJ") && !in_text {
            return Err(format!("{operator} outside BT/ET").into());
        }
        if matches!(operator, "q" | "Q" | "BT" | "ET" | "EMC") && !operands.is_empty() {
            return Err(format!("{operator} takes no operands").into());
        }
        match operator {
            "q" => stack.push(state),
            "Q" => state = stack.pop().ok_or("unbalanced Q")?,
            "cm" => state.ctm = multiply(matrix(operands)?, state.ctm),
            "BT" => {
                if in_text {
                    return Err("nested BT".into());
                }
                in_text = true;
                (tm, tlm) = (IDENTITY, IDENTITY);
            }
            "ET" => {
                if !in_text {
                    return Err("ET without BT".into());
                }
                in_text = false;
            }
            "Tm" => {
                tm = matrix(operands)?;
                tlm = tm;
            }
            "Td" => {
                let m = numbers(operands, 2)?;
                tlm = multiply([1.0, 0.0, 0.0, 1.0, m[0], m[1]], tlm);
                tm = tlm;
            }
            "Tf" => {
                let name = operands.first().ok_or("Tf without font")?.as_name()?;
                let index = fonts
                    .iter()
                    .position(|(resource, _)| resource == name)
                    .ok_or("unknown font resource")?;
                let size = numbers(operands.get(1..).unwrap_or_default(), 1)?[0];
                state.font = Some((index, size));
            }
            "Tc" => state.char_spacing = numbers(operands, 1)?[0],
            "Tr" => {
                let mode = numbers(operands, 1)?[0];
                if mode.fract() != 0.0 {
                    return Err("Tr with a fractional mode".into());
                }
                state.render_mode = mode as i64;
            }
            "BMC" => {
                one_name(operator, operands)?;
                marked.push(None);
            }
            "BDC" => {
                let [Object::Name(_), properties] = operands.as_slice() else {
                    return Err("BDC needs a tag and properties".into());
                };
                let text = match properties {
                    Object::Dictionary(properties) => actual_text(properties)?,
                    Object::Name(name) => resources
                        .properties
                        .get(name)
                        .cloned()
                        .ok_or("unknown marked-content properties")?,
                    _ => return Err("BDC without properties".into()),
                };
                // Inside an ActualText span the outer text already replaces
                // everything, so a nested span is ignored.
                let nested = marked.iter().any(Option::is_some);
                marked.push(text.filter(|_| !nested).map(|text| {
                    spans.push(text);
                    spans.len() - 1
                }));
            }
            "EMC" => {
                marked.pop().ok_or("unbalanced EMC")?;
            }
            // Word spacing only applies to the single-byte code 32.
            "Tw" => {}
            "Tz" | "Ts" => {
                let neutral = if operation.operator == "Tz" {
                    100.0
                } else {
                    0.0
                };
                if numbers(operands, 1)?[0] != neutral {
                    return Err(format!("operator {} is not handled", operation.operator).into());
                }
            }
            "TD" | "T*" | "'" | "\"" | "TL" | "d0" | "d1" => {
                return Err(format!("operator {} is not handled", operation.operator).into());
            }
            "Do" => {
                let name = one_name(operator, operands)?;
                if resources.xobjects.get(name).map(Vec::as_slice) != Some(b"Image") {
                    return Err("only image XObjects are handled".into());
                }
            }
            "gs" => {
                let name = one_name(operator, operands)?;
                if resources.font_states.contains(name) {
                    return Err("ExtGState fonts are not handled".into());
                }
            }
            "Tj" | "TJ" => {
                let (index, size) = state.font.ok_or("text without font")?;
                if state.render_mode != 0 {
                    return Err(format!("text render mode {}", state.render_mode).into());
                }
                let font = &fonts[index].1;
                let items: &[Object] = if operation.operator == "TJ" {
                    match operands.as_slice() {
                        [Object::Array(items)] => items,
                        _ => return Err("TJ needs one array".into()),
                    }
                } else {
                    match operands.as_slice() {
                        [Object::String(..)] => operands,
                        _ => return Err("Tj needs one string".into()),
                    }
                };
                // The outermost ActualText replaces everything inside it.
                let span = marked.iter().find_map(|entry| *entry);
                for item in items {
                    match item {
                        Object::String(bytes, _) => {
                            if bytes.len() % 2 != 0 {
                                return Err("expected two-byte CIDs".into());
                            }
                            for pair in bytes.as_chunks::<2>().0 {
                                let cid = u32::from(pair[0]) << 8 | u32::from(pair[1]);
                                let m = multiply(tm, state.ctm);
                                glyphs.push(PdfGlyph {
                                    font: index,
                                    face: font.face,
                                    gid: font.gid(cid)?,
                                    logical: font.to_unicode.get(&cid).cloned().unwrap_or_default(),
                                    actual_text: span,
                                    x: (m[4] - space.origin[0]) / space.pt,
                                    y: (space.height_pt - (m[5] - space.origin[1])) / space.pt,
                                    size: size * m[0].hypot(m[1]) / space.pt,
                                    y_size: size * m[2].hypot(m[3]) / space.pt,
                                    skew: (m[0] * m[2] + m[1] * m[3])
                                        / (m[0].hypot(m[1]) * m[2].hypot(m[3])),
                                    mirrored: m[0] * m[3] - m[1] * m[2] <= 0.0,
                                    // PDF space is y-up; scene rotation is measured y-down.
                                    degrees: (-m[1]).atan2(m[0]).to_degrees(),
                                });
                                let advance = font.width(cid) / 1000.0 * size + state.char_spacing;
                                tm = multiply([1.0, 0.0, 0.0, 1.0, advance, 0.0], tm);
                            }
                        }
                        adjustment => {
                            let shift = -f64::from(adjustment.as_float()?) / 1000.0 * size;
                            tm = multiply([1.0, 0.0, 0.0, 1.0, shift, 0.0], tm);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() || !marked.is_empty() || in_text {
        return Err("unbalanced q, BT or marked content".into());
    }
    Ok((glyphs, spans))
}

/// The single name operand of `BMC`, `Do` and `gs`.
fn one_name<'a>(operator: &str, operands: &'a [Object]) -> Result<&'a [u8], Error> {
    match operands {
        [Object::Name(name)] => Ok(name),
        _ => Err(format!("{operator} needs exactly one name").into()),
    }
}

/// Renders the first page into a pixmap of exactly `size` pixels. The page
/// box times `dpi / 72` may be a hair below an integer, so the size comes from
/// the scene instead of truncating the scaled box.
fn rasterize(bytes: &[u8], dpi: f64, size: [u32; 2]) -> Result<Image, Error> {
    let pdf = Pdf::new(bytes.to_vec()).map_err(|error| format!("hayro: {error:?}"))?;
    let cache = RenderCache::new();
    let render_settings = RenderSettings {
        hinting: false,
        ..RenderSettings::default()
    };
    let page = pdf.pages().iter().next().ok_or("no page")?;
    let mut context = RenderContext::new(u16::try_from(size[0])?, u16::try_from(size[1])?);
    let transform = Affine::scale(dpi / 72.0) * page.initial_transform(true).to_kurbo();
    render_into(
        page,
        &cache,
        &InterpreterSettings::default(),
        &render_settings,
        &mut context,
        transform,
    );
    context.flush();
    let mut pixmap = Pixmap::new(context.width(), context.height());
    context.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    let size = [u32::from(pixmap.width()), u32::from(pixmap.height())];
    let pixels = pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok((size, pixels))
}

fn read_rgb(path: &Path) -> Result<Image, Error> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(fs::File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or("PNG too large")?];
    let frame = reader.next_frame(&mut buffer)?;
    if !matches!(frame.color_type, png::ColorType::Rgb | png::ColorType::Rgba) {
        return Err(format!("{}: expected an RGB or RGBA PNG", path.display()).into());
    }
    let channels = frame.color_type.samples();
    let pixels = buffer[..frame.buffer_size()]
        .chunks_exact(channels)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok(([frame.width, frame.height], pixels))
}

fn write_rgb(path: &Path, image: &Image) -> Result<(), Error> {
    let mut encoder = png::Encoder::new(fs::File::create(path)?, image.0[0], image.0[1]);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()?
        .write_image_data(&image.1.concat())?;
    Ok(())
}

fn distance(a: [u8; 3], b: [u8; 3]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (f64::from(*x) - f64::from(y)).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// Ink pixels of a page: those that moved from the art at least half way to
/// the ink colour. It does not depend on the hue of the ink or the art.
fn ink(image: &Image, art: &Image, colour: [u8; 3]) -> Pixels {
    let width = image.0[0] as usize;
    image
        .1
        .iter()
        .zip(&art.1)
        .enumerate()
        .filter(|(_, (pixel, background))| {
            distance(**pixel, **background) >= INK_COVERAGE * distance(colour, **background)
        })
        .map(|(index, _)| ((index % width) as i64, (index / width) as i64))
        .collect()
}

/// Ink pixels inside a line's rotated box, to attribute them to the line.
fn in_line_box(pixels: &Pixels, line: &SceneLine) -> Pixels {
    let scale = line.glyphs.iter().map(|g| g.size).fold(0.0, f64::max);
    let (sin, cos) = line.degrees.to_radians().sin_cos();
    pixels
        .iter()
        .copied()
        .filter(|&(column, row)| {
            let x = column as f64 - line.origin[0];
            let y = row as f64 - line.origin[1];
            let (u, v) = (cos * x + sin * y, -sin * x + cos * y);
            (-3.0..=line.width + 3.0).contains(&u)
                && (-scale - 3.0..=0.30 * scale + 3.0).contains(&v)
        })
        .collect()
}

/// Pixels of `source` with no pixel of `target` within `radius` px: Euclidean
/// radius or, with `each_axis`, the square (Chebyshev) neighbourhood.
fn outside(source: &Pixels, target: &Pixels, radius: i64, each_axis: bool) -> usize {
    let neighbourhood: Vec<(i64, i64)> = (-radius..=radius)
        .flat_map(|i| (-radius..=radius).map(move |j| (i, j)))
        .filter(|(i, j)| each_axis || i * i + j * j <= radius * radius)
        .collect();
    source
        .iter()
        .filter(|(x, y)| {
            !neighbourhood
                .iter()
                .any(|(i, j)| target.contains(&(x + i, y + j)))
        })
        .count()
}

fn bounds(pixels: &Pixels) -> Option<[i64; 4]> {
    Some([
        pixels.iter().map(|p| p.0).min()?,
        pixels.iter().map(|p| p.1).min()?,
        pixels.iter().map(|p| p.0).max()?,
        pixels.iter().map(|p| p.1).max()?,
    ])
}
